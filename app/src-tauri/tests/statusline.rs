//! The independent status-line usage preference: off when absent or malformed, atomic and private when on.
mod common;

use busyholm_app::statusline;

#[test]
fn the_statusline_usage_switch_is_off_until_written_and_private_when_on() {
    let dir = common::temp_dir("statusline-preference");
    assert!(!statusline::enabled(&dir));
    statusline::set_enabled(&dir, true).unwrap();
    assert!(statusline::enabled(&dir));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(statusline::path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    statusline::set_enabled(&dir, false).unwrap();
    assert!(!statusline::enabled(&dir));
}

#[test]
fn malformed_statusline_preference_means_off_not_a_failure() {
    let dir = common::temp_dir("statusline-preference-bad");
    std::fs::write(statusline::path(&dir), b"{ not json").unwrap();
    assert!(!statusline::enabled(&dir));
    std::fs::write(statusline::path(&dir), br#"{"v":1,"enabled":true,"extra":1}"#).unwrap();
    assert!(!statusline::enabled(&dir), "closed shape");
}

#[test]
fn turning_the_switch_off_removes_the_runout_handoff_and_a_missing_one_is_fine() {
    let dir = common::temp_dir("statusline-preference-cleanup");
    let handoff = dir.join("usage-runout.json");
    statusline::set_enabled(&dir, true).unwrap();
    std::fs::write(&handoff, br#"{"v":1,"written_at":1,"claude":{}}"#).unwrap();
    statusline::set_enabled(&dir, false).unwrap();
    assert!(!handoff.exists(), "off removes the collector handoff");
    statusline::set_enabled(&dir, false).unwrap();
    assert!(!handoff.exists(), "a missing handoff is fine");
}
