use collector::UsageStore;
use collector::contracts::{agent_event::EventUsage, common::{Provider, Window}};

const BASE: u64 = 1_791_806_400_000;
const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const ROOT: &str = "00000000000000000000000000000003";

fn usage(provider: Provider, window: Window, pct: f64, at: u64, reset: u64) -> EventUsage {
    EventUsage { provider, window, used_pct: pct, resets_at: reset, observed_at: at }
}

fn feed(store: &mut UsageStore, pct: f64, at: u64, reset: u64) {
    assert!(store.insert_scoped_clock(usage(Provider::Claude, Window::FiveHour, pct, at, reset), None, ROOT.into(), at, at));
}

fn steady(store: &mut UsageStore) -> u64 {
    let reset = BASE + 4 * HOUR;
    for i in 0..=12u64 {
        let at = BASE + i * 5 * MIN;
        feed(store, 40.0 + i as f64 * 3.0, at, reset);
    }
    BASE + 60 * MIN
}

fn shown(store: &UsageStore, wall: u64, mono: u64) -> Option<u64> {
    store.runouts_at(wall, mono).first().map(|r| r.runout_at)
}

#[test]
fn uneven_millisecond_samples_keep_their_one_hour_edge() {
    let mut store = UsageStore::default();
    let reset = BASE + 4 * HOUR;
    for i in 0..13u64 {
        let at = BASE + i * 305_000 + (i * 137) % 911;
        feed(&mut store, 40.0 + i as f64 * 2.5, at, reset);
    }
    let end = BASE + 3_660_000 + (12 * 137) % 911;
    let at = shown(&store, end, end).expect("the newest sample older than one hour must start the window");
    let expected = BASE + 129 * MIN;
    assert!(at.abs_diff(expected) <= MIN, "got {at}, expected about {expected}");
}

#[test]
fn samples_every_second_still_keep_an_hour_edge() {
    let mut store = UsageStore::default();
    let reset = BASE + 4 * HOUR;
    for i in 0..=4_200u64 {
        feed(&mut store, 30.0 + i as f64 * 0.015, BASE + i * 1_000, reset);
    }
    let end = BASE + 70 * MIN;
    assert!(shown(&store, end, end).is_some(), "dense samples must not push the hour edge out of the point cap");
}

#[test]
fn too_few_samples_and_too_short_a_history_show_nothing() {
    let mut store = UsageStore::default();
    let reset = BASE + 4 * HOUR;
    for i in 0..4u64 {
        let at = BASE + i * 5 * MIN;
        feed(&mut store, 40.0 + i as f64 * 2.0, at, reset);
    }
    assert_eq!(shown(&store, BASE + 15 * MIN, BASE + 15 * MIN), None);
}

#[test]
fn a_pause_hides_the_answer() {
    let mut store = UsageStore::default();
    let reset = BASE + 6 * HOUR;
    for (at, pct) in [(0, 40.0), (5, 46.0), (10, 52.0), (15, 58.0), (45, 58.0), (50, 60.0), (55, 62.0), (60, 64.0), (65, 66.0)] {
        feed(&mut store, pct, BASE + at * MIN, reset);
    }
    let end = BASE + 65 * MIN;
    assert_eq!(shown(&store, end, end), None, "a 30 minute flat pause stays hidden");
}

#[test]
fn a_falling_percentage_shows_nothing() {
    let mut store = UsageStore::default();
    let steady_end = steady(&mut store);
    assert!(shown(&store, steady_end, steady_end).is_some());
    let end = BASE + 65 * MIN;
    feed(&mut store, 20.0, end, BASE + 4 * HOUR);
    assert_eq!(shown(&store, end, end), None);
}

#[test]
fn a_reset_that_has_passed_shows_nothing() {
    let mut store = UsageStore::default();
    let reset = BASE + 20 * MIN;
    for i in 0..=12u64 {
        let at = BASE + i * 5 * MIN;
        feed(&mut store, 40.0 + i as f64 * 2.0, at, reset);
    }
    let end = BASE + 60 * MIN;
    assert_eq!(shown(&store, end, end), None);
}

#[test]
fn a_sample_that_is_no_longer_fresh_shows_nothing() {
    let mut store = UsageStore::default();
    let end = steady(&mut store);
    assert_eq!(shown(&store, end + 11 * MIN, end + 11 * MIN), None);
}

#[test]
fn a_runout_after_the_reset_is_not_shown() {
    let mut store = UsageStore::default();
    let reset = BASE + 62 * MIN;
    for i in 0..=12u64 {
        let at = BASE + i * 5 * MIN;
        feed(&mut store, 92.0 + i as f64 * 0.5, at, reset);
    }
    let end = BASE + 60 * MIN;
    assert_eq!(shown(&store, end, end), None);
}

#[test]
fn providers_and_windows_never_share_a_history() {
    let mut store = UsageStore::default();
    let reset = BASE + 4 * HOUR;
    for i in 0..16u64 {
        let at = BASE + i * 4 * MIN;
        let provider = if i % 2 == 0 { Provider::Claude } else { Provider::Codex };
        let window = if (i / 2) % 2 == 0 { Window::FiveHour } else { Window::Weekly };
        let sample = usage(provider, window, 40.0 + i as f64 * 0.8, at, reset);
        assert!(store.insert_scoped_clock(sample, None, ROOT.into(), at, at));
    }
    let end = BASE + 60 * MIN;
    assert!(store.runouts_at(end, end).is_empty());
}

#[test]
fn a_clock_jump_hides_the_answer() {
    let mut store = UsageStore::default();
    let end = steady(&mut store);
    assert!(shown(&store, end, end).is_some());
    assert_eq!(shown(&store, end + HOUR, end), None, "wall forward, monotonic unchanged");
    assert_eq!(shown(&store, end - HOUR, end), None, "wall backward, monotonic unchanged");
}

#[test]
fn reset_times_within_two_minutes_keep_the_history() {
    let mut store = UsageStore::default();
    let offsets = [0, 30_000, 90_000, 45_000, 100_000, 60_000, 110_000, 70_000, 0, 30_000, 80_000, 20_000, 50_000];
    for (i, offset) in offsets.into_iter().enumerate() {
        let at = BASE + i as u64 * 5 * MIN;
        feed(&mut store, 40.0 + i as f64 * 3.0, at, BASE + 4 * HOUR + offset);
    }
    let end = BASE + 60 * MIN;
    assert!(shown(&store, end, end).is_some(), "small reset corrections use the newest reset, not a fresh history");
}

#[test]
fn a_reset_jump_over_two_minutes_clears_the_history() {
    let mut store = UsageStore::default();
    let end = steady(&mut store);
    assert!(shown(&store, end, end).is_some());
    feed(&mut store, 88.0, BASE + 65 * MIN, BASE + 4 * HOUR + 121_000);
    let end = BASE + 65 * MIN;
    assert_eq!(shown(&store, end, end), None);
}
