//! Shape of the status-line runout handoff: exact single Claude windows only, no account guesswork.

use collector::usage_runout;
use collector::UsageRunout;
use busyholm_contracts::{common::{Provider, Window}, snapshot::SnapshotLimit};

fn limit(window: Window, account: Option<&str>, root: &str) -> SnapshotLimit {
    SnapshotLimit {
        provider: Provider::Claude,
        window,
        account_id: account.map(str::to_string),
        root_id: root.into(),
        used_pct: 42.0,
        resets_at: 1_791_817_200_000,
        observed_at: 1_791_806_400_000,
        stale: false,
    }
}

fn runout(window: Window, account: Option<&str>, root: &str) -> UsageRunout {
    UsageRunout { provider: Provider::Claude, window, account_id: account.map(str::to_string), root_id: root.into(), runout_at: 1_791_810_000_000 }
}

#[test]
fn one_claude_window_carries_the_matching_runout() {
    let limits = vec![limit(Window::FiveHour, None, "root")];
    let runouts = vec![runout(Window::FiveHour, None, "root")];
    let v = usage_runout::value(&limits, &runouts, 1_791_806_500_000);
    assert_eq!(v["v"], 1);
    assert_eq!(v["written_at"], 1_791_806_500_000u64);
    let five = &v["claude"]["five_hour"];
    assert_eq!(five["used_pct"], 42.0);
    assert_eq!(five["resets_at"], 1_791_817_200_000u64);
    assert_eq!(five["runout_at"], 1_791_810_000_000u64);
    assert!(v["claude"].get("seven_day").is_none());
}

#[test]
fn a_wrong_root_or_a_second_account_is_never_guessed() {
    let limits = vec![limit(Window::FiveHour, None, "root")];
    let wrong = vec![runout(Window::FiveHour, None, "other")];
    let v = usage_runout::value(&limits, &wrong, 1);
    assert!(v["claude"]["five_hour"].get("runout_at").is_none());

    let two = vec![limit(Window::FiveHour, Some("a"), "root"), limit(Window::FiveHour, Some("b"), "root")];
    let runouts = vec![runout(Window::FiveHour, Some("a"), "root")];
    let v = usage_runout::value(&two, &runouts, 1);
    assert!(v["claude"].get("five_hour").is_none(), "two accounts cannot be told apart by the status line");
}

#[test]
fn the_weekly_window_is_written_under_the_statusline_key() {
    let limits = vec![limit(Window::Weekly, None, "root")];
    let runouts = vec![runout(Window::Weekly, None, "root")];
    let v = usage_runout::value(&limits, &runouts, 1);
    assert_eq!(v["claude"]["seven_day"]["runout_at"], 1_791_810_000_000u64);
}

#[test]
fn the_write_comparison_leaves_out_the_changing_observation_clock() {
    let limits = vec![limit(Window::FiveHour, None, "root")];
    let runouts = vec![runout(Window::FiveHour, None, "root")];
    let compare = usage_runout::comparison_value(&limits, &runouts);
    assert!(compare["claude"]["five_hour"].get("observed_at").is_none());
    assert_eq!(compare["claude"]["five_hour"]["runout_at"], 1_791_810_000_000u64);
}

fn scratch_dir(name: &str) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test-output").join(format!("{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn a_damaged_statusline_switch_means_off_to_the_collector() {
    let dir = scratch_dir("usage-runout-switch");
    let path = dir.join("statusline-setting.json");
    std::fs::write(&path, br#"{"v":1,"enabled":true}"#).unwrap();
    assert!(usage_runout::enabled(&dir), "the exact written shape is on");
    for damaged in [
        r#"{"v":1,"enabled":true,"other":0}"#,
        r#"{"v":1,"enabled":false,"enabled":true}"#,
        "{",
    ] {
        std::fs::write(&path, damaged).unwrap();
        assert!(!usage_runout::enabled(&dir), "damaged switch was on: {damaged}");
    }
    std::fs::remove_file(&path).unwrap();
    assert!(!usage_runout::enabled(&dir), "a missing switch is off");
}
