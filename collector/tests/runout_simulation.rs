use collector::UsageStore;
use collector::contracts::agent_event::EventUsage;
use collector::contracts::common::{Provider, Window};

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const ROOT: &str = "00000000000000000000000000000003";

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1u64 << 53) as f64)
    }
    fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.f64()
    }
}

fn usage(pct: f64, at: u64, reset: u64) -> EventUsage {
    EventUsage { provider: Provider::Claude, window: Window::FiveHour, used_pct: pct, resets_at: reset, observed_at: at }
}

fn rounded_five(at: u64) -> u64 {
    ((at + 150_000) / 300_000) * 300_000
}

fn quantized(value: f64, step: f64, floor: bool) -> f64 {
    if floor { (value / step).floor() * step } else { (value / step + 0.5).floor() * step }
}

fn continuous_at(continuous: &[f64], elapsed_ms: u64) -> f64 {
    let minute = (elapsed_ms / MIN) as usize;
    let base = continuous[minute.min(continuous.len() - 1)];
    if minute + 1 >= continuous.len() { return base; }
    let part = (elapsed_ms % MIN) as f64 / MIN as f64;
    base + (continuous[minute + 1] - base) * part
}

#[derive(Default)]
struct Counts {
    days_shown: usize,
    first_right: usize,
    first_wrong: usize,
    minutes_shown: usize,
    minutes_right: usize,
    minutes_wrong: usize,
    jumps: usize,
    transitions: usize,
}

/// One deterministic synthetic day. The real use is continuous; the app only receives the
/// quantized percentage selected by this run. A day keeps its underlying active speed.
fn simulate_day(day: usize, step: f64, floor: bool) -> Counts {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (day as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    let start = 1_791_806_400_000 + day as u64 * 24 * HOUR;
    let reset = start + 5 * HOUR;
    let pattern = day % 3;
    let mean_rate = rng.range(6.0, 32.0);
    let mut pct = rng.range(18.0, 58.0);
    let mut minute_rates = vec![0.0f64; 5 * 60];
    let mut minute = 0usize;
    let steady_multiplier = rng.range(0.9, 1.1);
    let low_burst_multiplier = rng.range(0.35, 0.75);
    let high_burst_multiplier = rng.range(1.25, 1.8);
    let active_pause_multiplier = rng.range(1.2, 1.9);
    let mut burst_block = 0usize;
    while minute < minute_rates.len() {
        let block = match pattern {
            0 => 60,
            1 => rng.range(10.0, 28.0) as usize,
            _ => rng.range(20.0, 55.0) as usize,
        };
        let pause = if pattern == 2 { rng.range(5.0, 28.0) as usize } else { 0 };
        let multiplier = match pattern {
            0 => steady_multiplier,
            1 if burst_block % 2 == 0 => high_burst_multiplier,
            1 => low_burst_multiplier,
            _ => active_pause_multiplier,
        };
        burst_block += usize::from(pattern == 1);
        let active_rate = mean_rate * multiplier / 60.0;
        for _ in 0..block {
            if minute >= minute_rates.len() { break; }
            minute_rates[minute] = active_rate;
            minute += 1;
        }
        for _ in 0..pause {
            if minute >= minute_rates.len() { break; }
            minute_rates[minute] = 0.0;
            minute += 1;
        }
    }

    let mut continuous = Vec::with_capacity(minute_rates.len() + 1);
    continuous.push(pct);
    let mut actual = None;
    for (i, rate) in minute_rates.iter().enumerate() {
        pct += rate;
        if pct >= 100.0 && actual.is_none() {
            actual = Some(start + (i as u64 + 1) * MIN);
            pct = 100.0;
        }
        continuous.push(pct.min(100.0));
    }
    let mut store = UsageStore::default();
    let mut events = Vec::new();
    let mut observed = start + rng.range(400.0, 1_800.0) as u64;
    while observed < reset {
        let elapsed = observed - start;
        let value = quantized(continuous_at(&continuous, elapsed), step, floor);
        if value >= 100.0 { break; }
        let arrived = observed + rng.range(250.0, 1_800.0) as u64;
        let inserted = store.insert_scoped_clock(usage(value, observed, reset), None, ROOT.into(), arrived, arrived);
        if inserted {
            let answer = store.runouts_at(arrived, arrived).first().map(|r| rounded_five(r.runout_at));
            events.push((arrived - start, answer));
        }
        let gap_seconds = if rng.f64() < 0.06 { rng.range(120.0, 240.0) } else { rng.range(5.0, 90.0) };
        observed += (gap_seconds.max(1.0) * 1_000.0) as u64;
    }

    let mut counts = Counts::default();
    for pair in events.windows(2) {
        if let (Some(before), Some(after)) = (pair[0].1, pair[1].1) {
            counts.transitions += 1;
            if before.abs_diff(after) > 15 * MIN { counts.jumps += 1; }
        }
    }

    let mut event_index = 0usize;
    let mut current = None;
    let mut first = None;
    for minute in 0..=300usize {
        let minute_ms = minute as u64 * MIN;
        while event_index < events.len() && events[event_index].0 <= minute_ms {
            current = events[event_index].1;
            event_index += 1;
        }
        let at = start + minute_ms;
        let Some(estimate) = current.filter(|estimate| *estimate > at && *estimate < reset) else { continue; };
        if first.is_none() { first = Some((minute, estimate)); }
        counts.minutes_shown += 1;
        let mut right = false;
        if let Some(hit) = actual.filter(|hit| *hit <= reset && *hit > at) {
            let left = hit - at;
            let guessed = estimate.saturating_sub(at);
            let tolerance = (left as f64 * 0.2).max(10.0 * MIN as f64);
            right = (guessed.abs_diff(left) as f64) <= tolerance;
        }
        if right { counts.minutes_right += 1; } else { counts.minutes_wrong += 1; }
    }

    if let Some((minute, estimate)) = first {
        let at = start + minute as u64 * MIN;
        let mut right = false;
        if let Some(hit) = actual.filter(|hit| *hit <= reset && *hit > at) {
            let left = hit - at;
            let guessed = estimate.saturating_sub(at);
            right = (guessed.abs_diff(left) as f64) <= left as f64 * 0.2;
        }
        counts.days_shown = 1;
        if right { counts.first_right = 1; } else { counts.first_wrong = 1; }
    }
    counts
}

fn measure_set(name: &str, start_day: usize, days: usize, step: f64, floor: bool) -> Counts {
    let mut total = Counts::default();
    for day in start_day..start_day + days {
        let one = simulate_day(day, step, floor);
        total.days_shown += one.days_shown;
        total.first_right += one.first_right;
        total.first_wrong += one.first_wrong;
        total.minutes_shown += one.minutes_shown;
        total.minutes_right += one.minutes_right;
        total.minutes_wrong += one.minutes_wrong;
        total.jumps += one.jumps;
        total.transitions += one.transitions;
    }
    total
}

fn print_counts(name: &str, start_day: usize, days: usize, total: &Counts) {
    let first_wrong_pct = if total.days_shown == 0 { 100.0 } else { total.first_wrong as f64 * 100.0 / total.days_shown as f64 };
    let minute_wrong_pct = if total.minutes_shown == 0 { 100.0 } else { total.minutes_wrong as f64 * 100.0 / total.minutes_shown as f64 };
    println!("runout simulation set={start_day} days={days} mode={name} days_shown={} first_right={} first_wrong={} first_wrong_pct={first_wrong_pct:.1} minutes_shown={} minutes_right={} minutes_wrong={} minute_wrong_pct={minute_wrong_pct:.1} jumps={} transitions={}",
        total.days_shown, total.first_right, total.first_wrong, total.minutes_shown, total.minutes_right, total.minutes_wrong, total.jumps, total.transitions);
}

#[test]
fn quantized_original_and_unseen_days_stay_within_the_gates() {
    let modes = [
        ("whole_rounded", 1.0, false),
        ("whole_floor", 1.0, true),
        ("claude_tenth_rounded", 0.1, false),
        ("claude_tenth_floor", 0.1, true),
    ];
    let sets = [(0usize, 200usize), (11000, 400), (12000, 400), (13000, 400), (14000, 400), (15000, 400)];
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = modes.iter().copied().map(|mode| scope.spawn(move || {
            sets.iter().copied().map(|(start_day, days)| (start_day, days, measure_set(mode.0, start_day, days, mode.1, mode.2))).collect::<Vec<_>>()
        })).collect();
        handles.into_iter().map(|handle| handle.join().unwrap()).collect::<Vec<_>>()
    });
    let mut failures = Vec::new();
    for ((name, _, _), mode_results) in modes.iter().zip(results.iter()) {
        for (start_day, days, total) in mode_results {
            print_counts(name, *start_day, *days, total);
            if total.days_shown < 40 { failures.push(format!("set {start_day} {name}: too few days ever show an answer: {}", total.days_shown)); }
            if total.first_wrong * 100 >= 25 * total.days_shown { failures.push(format!("set {start_day} {name}: first answer wrong {} of {}", total.first_wrong, total.days_shown)); }
            if total.minutes_wrong * 100 >= 10 * total.minutes_shown { failures.push(format!("set {start_day} {name}: shown minutes wrong {} of {}", total.minutes_wrong, total.minutes_shown)); }
            if total.jumps != 0 { failures.push(format!("set {start_day} {name}: answers jumped")); }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}
