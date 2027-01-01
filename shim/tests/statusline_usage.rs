//! Opt-in Claude usage in the wrapped status line. These tests run the real shim binary with
//! invented input, never an installed agent configuration.

use serde_json::json;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_busyholm-hook");
const SECRET: &str = "secret-path-0123456789";
const TOKEN: &str = "token-header-0123456789";

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn now_s() -> u64 {
    now_ms() / 1000
}

fn scratch(name: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let p = std::env::temp_dir().join(format!("bh-line-{}-{}-{name}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn private_write(path: &Path, text: String) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn dead_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

struct Case {
    dir: PathBuf,
    runtime: PathBuf,
}

fn case(name: &str, on: bool) -> Case {
    let dir = scratch(name);
    private_write(&dir.join("statusline-setting.json"), json!({"v":1,"enabled":on}).to_string());
    let runtime = dir.join("runtime.json");
    private_write(&runtime, format!(r#"{{"v":1,"port":{},"secret":"{SECRET}","token":"{TOKEN}"}}"#, dead_port()));
    Case { dir, runtime }
}

fn write_prev(dir: &Path, command: &str) -> PathBuf {
    let p = dir.join("prev.json");
    private_write(&p, json!({"type":"command","command":command,"padding":0}).to_string());
    p
}

struct Out {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    elapsed: Duration,
}

fn run_status(case: &Case, prev: &Path, input: &str, envs: &[(&str, &str)]) -> Out {
    let start = Instant::now();
    let mut cmd = Command::new(BIN);
    cmd.args([
        "statusline",
        "--runtime",
        case.runtime.to_str().unwrap(),
        "--prev-file",
        prev.to_str().unwrap(),
        "--owner",
        "abcdef0123456789",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .env_remove("NO_COLOR")
    .env_remove("COLUMNS")
    .env_remove("LC_TIME");
    if !envs.iter().any(|(k, _)| *k == "LC_ALL") {
        cmd.env("LC_ALL", "C");
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    Out { code: out.status.code(), stdout: out.stdout, stderr: out.stderr, elapsed: start.elapsed() }
}

fn doc_at(five_pct: f64, five_reset: u64, week_pct: Option<f64>) -> String {
    let mut limits = json!({"five_hour":{"used_percentage":five_pct,"resets_at":five_reset}});
    if let Some(pct) = week_pct {
        limits["seven_day"] = json!({"used_percentage":pct,"resets_at":five_reset + 4 * 24 * 3600});
    }
    json!({
        "session_id":"invented-session",
        "cwd":"/BHCANARY_cwd",
        "model":{"display_name":"BHCANARY_model"},
        "cost":{"total_cost_usd":12.5},
        "rate_limits":limits,
    })
    .to_string()
}

fn doc(five_pct: f64, week_pct: Option<f64>) -> String {
    doc_at(five_pct, now_s() + 3 * 3600, week_pct)
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

fn clock_shape(s: &str) -> bool {
    let plain = |x: &str| {
        let (h, m) = x.split_once(':').unwrap_or(("", ""));
        h.len() == 2 && m.len() == 2 && h.bytes().all(|b| b.is_ascii_digit()) && m.bytes().all(|b| b.is_ascii_digit())
    };
    if plain(s) {
        return true;
    }
    let Some((t, ampm)) = s.split_once(' ') else { return false };
    if ampm != "AM" && ampm != "PM" {
        return false;
    }
    let Some((h, m)) = t.split_once(':') else { return false };
    (1..=2).contains(&h.len()) && m.len() == 2 && h.bytes().all(|b| b.is_ascii_digit()) && m.bytes().all(|b| b.is_ascii_digit())
}

fn assert_basic_shape(stdout: &[u8], prefix: &str, pct: &str) {
    let s = text(stdout);
    let start = format!("{prefix} 5h {pct} to ");
    assert!(s.starts_with(&start), "missing 5-hour part in {s:?}");
    assert!(s.ends_with(", week 18%\n"), "missing weekly part in {s:?}");
    let rest = &s[start.len()..s.len() - ", week 18%\n".len()];
    assert!(clock_shape(rest), "not a clock time: {rest:?}");
}

fn write_runout(case: &Case, pct: f64, reset_s: u64, runout_at: u64, written_at: u64, observed_at: u64) {
    private_write(
        &case.dir.join("usage-runout.json"),
        json!({
            "v":1,
            "written_at":written_at,
            "claude":{"five_hour":{
                "used_pct":pct,
                "resets_at":reset_s * 1000,
                "observed_at":observed_at,
                "stale":false,
                "runout_at":runout_at,
            }},
        })
        .to_string(),
    );
}

fn write_week_runout(case: &Case, pct: f64, reset_s: u64, runout_at: u64, written_at: u64, observed_at: u64) {
    private_write(
        &case.dir.join("usage-runout.json"),
        json!({
            "v":1,
            "written_at":written_at,
            "claude":{"seven_day":{
                "used_pct":pct,
                "resets_at":reset_s * 1000,
                "observed_at":observed_at,
                "stale":false,
                "runout_at":runout_at,
            }},
        })
        .to_string(),
    );
}

fn weekday_after(s: &str, marker: &str) -> bool {
    let Some(pos) = s.find(marker) else { return false };
    let first = s[pos + marker.len()..].split_whitespace().next().unwrap_or("");
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].contains(&first)
}

/// A timezone whose local time is in the last hour of today, plus a reset and runout just after
/// its midnight. POSIX offsets are subtracted from UTC, so the sign is intentionally inverted.
fn midnight_times() -> (String, u64, u64) {
    let now = now_s();
    let utc_hour = (now / 3600 % 24) as i32;
    let mut offset = utc_hour - 23;
    while offset > 12 { offset -= 24; }
    while offset < -12 { offset += 24; }
    let midnight = (now / 3600 + 1) * 3600;
    (format!("UTC{offset}"), midnight + 600, (midnight + 300) * 1000)
}

#[cfg(unix)]
#[test]
fn setting_off_leaves_the_prior_line_byte_exact() {
    let c = case("off", false);
    let prev = write_prev(&c.dir, r#"printf 'line1\r\nnul:\000\377 caf\303\251 end'"#);
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    assert_eq!(o.stdout, b"line1\r\nnul:\x00\xff caf\xc3\xa9 end".to_vec());
    assert_eq!(o.code, Some(0));
    assert!(o.stderr.is_empty());
}

#[cfg(unix)]
#[test]
fn the_short_usage_part_is_added_before_a_final_newline() {
    let c = case("basic", true);
    let prev = write_prev(&c.dir, "printf 'steady\\n'");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    assert_basic_shape(&o.stdout, "steady", "42%");
    assert_eq!(o.code, Some(0));
    assert!(o.stderr.is_empty());
}

#[cfg(unix)]
#[test]
fn empty_and_several_line_outputs_keep_their_bytes() {
    let c = case("empty-lines", true);
    let empty = write_prev(&c.dir, "printf ''");
    let o = run_status(&c, &empty, &doc(42.0, Some(18.0)), &[]);
    assert!(text(&o.stdout).starts_with("5h 42% to "), "empty prior line: {:?}", text(&o.stdout));
    assert!(!text(&o.stdout).starts_with(' '), "no leading separator on an empty line");

    let lines = write_prev(&c.dir, "printf 'one\\ntwo\\n'");
    let o = run_status(&c, &lines, &doc(42.0, Some(18.0)), &[]);
    assert!(text(&o.stdout).starts_with("one\ntwo 5h 42% to "), "several lines: {:?}", text(&o.stdout));
    assert!(text(&o.stdout).ends_with(", week 18%\n"));
}

#[cfg(unix)]
#[test]
fn unicode_wide_characters_no_color_and_a_narrow_terminal_are_not_reformatted() {
    let c = case("unicode", true);
    let prev = write_prev(&c.dir, r#"printf '\033[31m café\033[0m'"#);
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[("NO_COLOR", "1"), ("COLUMNS", "20")]);
    let prefix = "\x1b[31m café\x1b[0m";
    let s = text(&o.stdout);
    assert!(s.starts_with(&(prefix.to_string() + " 5h 42% to ")), "{s:?}");
    let added = &s[prefix.len()..];
    assert!(!added.contains('\x1b'), "the added text must not introduce colour");
    assert!(s.ends_with(", week 18%"));
}

#[cfg(unix)]
#[test]
fn zero_and_hundred_percent_are_true_numbers() {
    for (pct, shown) in [(0.0, "0%"), (100.0, "100%")] {
        let c = case(if pct == 0.0 { "zero" } else { "hundred" }, true);
        let prev = write_prev(&c.dir, "printf 'x'");
        let o = run_status(&c, &prev, &doc(pct, Some(18.0)), &[]);
        assert!(text(&o.stdout).contains(&format!("5h {shown} to ")), "{pct}: {:?}", text(&o.stdout));
    }
}

#[cfg(unix)]
#[test]
fn a_missing_week_and_an_already_reset_window_are_left_out() {
    let c = case("missing-week", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    let o = run_status(&c, &prev, &doc(42.0, None), &[]);
    assert!(text(&o.stdout).contains("5h 42% to "));
    assert!(!text(&o.stdout).contains("week"), "missing week invented: {:?}", text(&o.stdout));

    let c = case("already-reset", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    let input = doc_at(42.0, now_s().saturating_sub(1), Some(18.0));
    let o = run_status(&c, &prev, &input, &[]);
    assert!(!text(&o.stdout).contains("5h 42%"), "an elapsed reset must not be presented as current: {:?}", text(&o.stdout));
}

#[cfg(unix)]
#[test]
fn a_fresh_matching_runout_replaces_the_reset_time() {
    let c = case("runout", true);
    let reset = now_s() + 3 * 3600;
    let now = now_ms();
    write_runout(&c, 42.0, reset, now + 55 * 60_000, now, now);
    let prev = write_prev(&c.dir, "printf 'x'");
    let input = doc_at(42.0, reset, Some(18.0));
    let o = run_status(&c, &prev, &input, &[]);
    let s = text(&o.stdout);
    assert!(s.contains("5h 42% runs out about "), "{s:?}");
    assert!(!s.contains("5h 42% to "), "the short line uses the nearer honest time: {s:?}");
    assert!(s.ends_with(", week 18%"));
}

#[cfg(unix)]
#[test]
fn stale_mismatched_or_future_runout_state_is_ignored() {
    let reset = now_s() + 3 * 3600;
    let now = now_ms();
    for (name, pct, written, observed) in [
        ("stale-runout", 42.0, now.saturating_sub(6 * 60_000), now),
        ("mismatched-runout", 41.0, now, now),
        ("future-runout-state", 42.0, now + 5 * 60_000, now + 5 * 60_000),
    ] {
        let c = case(name, true);
        write_runout(&c, pct, reset, now + 55 * 60_000, written, observed);
        let prev = write_prev(&c.dir, "printf 'x'");
        let input = doc_at(42.0, reset, Some(18.0));
        let o = run_status(&c, &prev, &input, &[]);
        let s = text(&o.stdout);
        assert!(!s.contains("runs out about"), "{name}: {s:?}");
        assert!(s.contains("5h 42% to "), "current call numbers remain: {name}: {s:?}");
    }
}

#[cfg(unix)]
#[test]
fn times_follow_the_locale_12_or_24_hour_form() {
    let c = case("clock-form", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    let input = doc(42.0, Some(18.0));
    let twelve = run_status(&c, &prev, &input, &[("LC_ALL", "en_US.UTF-8")]);
    let twenty_four = run_status(&c, &prev, &input, &[("LC_ALL", "en_GB.UTF-8")]);
    let us = text(&twelve.stdout);
    let gb = text(&twenty_four.stdout);
    assert!(us.contains(" AM") || us.contains(" PM"), "en_US should use the 12-hour form: {us:?}");
    assert!(!gb.contains(" AM") && !gb.contains(" PM"), "en_GB should use the 24-hour form: {gb:?}");
}

#[cfg(unix)]
#[test]
fn two_calls_each_show_their_own_invocation_numbers() {
    let c = case("two-sessions", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    let one = run_status(&c, &prev, &doc(21.0, Some(18.0)), &[]);
    let two = run_status(&c, &prev, &doc(87.0, Some(64.0)), &[]);
    assert!(text(&one.stdout).contains("5h 21%") && text(&one.stdout).contains("week 18%"));
    assert!(text(&two.stdout).contains("5h 87%") && text(&two.stdout).contains("week 64%"));
}

#[cfg(unix)]
#[test]
fn no_running_app_or_incomplete_numbers_leave_the_line_as_today() {
    let c = case("no-runtime", true);
    std::fs::remove_file(&c.runtime).unwrap();
    let prev = write_prev(&c.dir, "printf 'x'");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    assert_eq!(o.stdout, b"x");

    let c = case("no-limits", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    for input in [
        json!({"session_id":"s"}).to_string(),
        json!({"session_id":"s","rate_limits":{"five_hour":{"used_percentage":42}}}).to_string(),
    ] {
        let o = run_status(&c, &prev, &input, &[]);
        assert_eq!(o.stdout, b"x", "incomplete input: {:?}", text(&o.stdout));
    }
}

#[cfg(unix)]
#[test]
fn a_failing_prior_command_keeps_its_bytes_and_exit_code() {
    let c = case("failing", true);
    let prev = write_prev(&c.dir, "printf 'bad'; exit 7");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    assert!(text(&o.stdout).starts_with("bad 5h 42% to "));
    assert_eq!(o.code, Some(7));
}

#[cfg(unix)]
#[test]
fn no_path_cost_or_text_is_added_to_the_status_line() {
    let c = case("privacy", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    assert!(!text(&o.stdout).contains("BHCANARY"), "{:?}", text(&o.stdout));
}

#[cfg(unix)]
#[test]
fn the_part_is_added_to_the_last_line_that_has_text() {
    let c = case("last-text-line", true);
    let prev = write_prev(&c.dir, "printf 'a\n\n'");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    let s = text(&o.stdout);
    assert!(s.starts_with("a 5h 42% to "), "part must join the last text line: {s:?}");
    assert!(s.ends_with(", week 18%\n\n"), "both final newlines stay final: {s:?}");
    assert!(!s.starts_with("a\n5h"), "part must not sit on an empty line: {s:?}");

    let prev = write_prev(&c.dir, "printf '\n\n'");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    let s = text(&o.stdout);
    assert!(s.starts_with("5h 42% to "), "the part comes first when there is no text: {s:?}");
    assert!(s.ends_with(", week 18%\n\n"), "the command's own newlines stay: {s:?}");

    let prev = write_prev(&c.dir, "printf 'a\r\n\r\n'");
    let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
    assert!(text(&o.stdout).ends_with(", week 18%\r\n\r\n"), "CRLF pairs stay final: {:?}", text(&o.stdout));
}

#[cfg(unix)]
#[test]
fn a_week_runout_on_another_day_names_the_weekday_in_12_and_24_hour_forms() {
    for (name, locale, twelve) in [("weekday-12", "en_US.UTF-8", true), ("weekday-24", "en_GB.UTF-8", false)] {
        let c = case(name, true);
        let start = now_s();
        let reset = start + 52 * 3600;
        let runout = (start + 50 * 3600) * 1000;
        let now = now_ms();
        // A clock a little ahead after a clock change is inside the existing tolerance and must not erase the day.
        write_week_runout(&c, 80.0, reset, runout, now + 20_000, now + 20_000);
        let prev = write_prev(&c.dir, "printf 'x'");
        let input = json!({"session_id":"s","rate_limits":{"seven_day":{"used_percentage":80.0,"resets_at":reset}}}).to_string();
        let o = run_status(&c, &prev, &input, &[("LC_ALL", locale)]);
        let s = text(&o.stdout);
        assert!(s.contains("week 80% runs out about "), "{name}: {s:?}");
        assert!(weekday_after(s, "week 80% runs out about "), "another local day needs its weekday: {name}: {s:?}");
        assert_eq!(s.contains(" AM") || s.contains(" PM"), twelve, "clock form mismatch: {name}: {s:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_five_hour_runout_across_midnight_names_the_weekday_but_the_reset_does_not() {
    let c = case("five-weekday", true);
    let (tz, reset, runout) = midnight_times();
    let now = now_ms();
    write_runout(&c, 42.0, reset, runout, now, now);
    let prev = write_prev(&c.dir, "printf 'x'");
    let input = doc_at(42.0, reset, None);
    let envs = [("TZ", tz.as_str()), ("LC_ALL", "en_GB.UTF-8")];
    let o = run_status(&c, &prev, &input, &envs);
    let s = text(&o.stdout);
    assert!(s.contains("5h 42% runs out about "), "{s:?}");
    assert!(weekday_after(s, "5h 42% runs out about "), "a runout after midnight needs its weekday: {s:?}");

    std::fs::remove_file(c.dir.join("usage-runout.json")).unwrap();
    let o = run_status(&c, &prev, &input, &envs);
    let s = text(&o.stdout);
    assert!(s.contains("5h 42% to "), "without the handoff the reset remains: {s:?}");
    assert!(!weekday_after(s, "5h 42% to "), "a five-hour reset clock time stays bare: {s:?}");
}


#[cfg(unix)]
#[test]
fn a_damaged_preference_means_off_and_the_prior_line_is_byte_exact() {
    let c = case("damaged-preference", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    for damaged in [
        r#"{"v":1,"enabled":true,"other":0}"#,
        r#"{"v":1,"enabled":false,"enabled":true}"#,
        "{",
    ] {
        private_write(&c.dir.join("statusline-setting.json"), damaged.to_string());
        let o = run_status(&c, &prev, &doc(42.0, Some(18.0)), &[]);
        assert_eq!(o.stdout, b"x", "damaged switch printed usage: {damaged}");
    }
}

#[cfg(unix)]
#[test]
fn the_opt_in_read_adds_less_than_twenty_milliseconds() {
    let c = case("speed", true);
    let prev = write_prev(&c.dir, "printf 'x'");
    let input = doc(42.0, Some(18.0));
    let mut on = Vec::new();
    let mut off = Vec::new();
    for i in 0..36 {
        private_write(&c.dir.join("statusline-setting.json"), json!({"v":1,"enabled":i % 2 == 0}).to_string());
        let o = run_status(&c, &prev, &input, &[]);
        if i % 2 == 0 {
            on.push(o.elapsed);
        } else {
            off.push(o.elapsed);
        }
    }
    on.sort();
    off.sort();
    let added = on[0].saturating_sub(off[0]);
    assert!(added < Duration::from_millis(20), "best on {:?}, best off {:?}, added {:?}", on[0], off[0], added);
}
