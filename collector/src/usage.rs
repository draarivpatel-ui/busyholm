use std::collections::{BTreeMap, VecDeque};
use busyholm_contracts::{agent_event::EventUsage, common::{InstanceId, Ms, Provider, Window}, snapshot::SnapshotLimit};
use serde::{Deserialize, Serialize};

const HISTORY_MS: u64 = 3_600_000;
const MIN_SPAN_MS: u64 = 3_600_000;
const FRESH_MS: u64 = 600_000;
const PAUSE_MS: u64 = 600_000;
const CLOCK_TOLERANCE_MS: i128 = 5_000;
const RESET_TOLERANCE_MS: u64 = 120_000;
const MIN_POINTS: usize = 5;
const MIN_GAIN: f64 = 0.5;
const FLAT_EPS: f64 = 0.05;
const MAX_CHUNK_RATE_SPREAD: f64 = 0.14;
const HORIZON_SPAN_NUM: u64 = 3;
const HORIZON_SPAN_DEN: u64 = 2;
const SAFETY_FACTOR: f64 = 0.9;
const ROUNDING_MARGIN_MS: u64 = 150_000;
const MAX_POINTS: usize = 1024;
const MIN_POINT_GAP_MS: u64 = 4_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRunout {
    pub provider: Provider,
    pub window: Window,
    pub account_id: Option<InstanceId>,
    pub root_id: InstanceId,
    pub runout_at: Ms,
}

#[derive(Clone)]
struct UsagePoint { sample: EventUsage, wall: u64, mono: u64 }
struct UsageSeries { latest: EventUsage, points: VecDeque<UsagePoint> }
type Key = (Provider, Window, Option<String>, String);

fn clock_offset(wall: u64, mono: u64) -> i128 { wall as i128 - mono as i128 }

fn estimate(series: &UsageSeries, wall: u64, mono: u64) -> Option<u64> {
    let latest = &series.latest;
    if latest.used_pct >= 100.0 || latest.resets_at <= wall || latest.observed_at > wall { return None; }
    if wall.saturating_sub(latest.observed_at) > FRESH_MS { return None; }
    let offset = clock_offset(wall, mono);
    let cutoff = latest.observed_at.saturating_sub(HISTORY_MS);
    let window_start = series.points.iter().enumerate()
        .filter(|(_, p)| p.sample.observed_at <= cutoff)
        .max_by_key(|(_, p)| p.sample.observed_at)
        .map(|(index, _)| index)
        .unwrap_or(0);
    let points: Vec<_> = series.points.iter().skip(window_start).collect();
    if points.len() < MIN_POINTS { return None; }
    if points.iter().any(|p| mono < p.mono || (offset - clock_offset(p.wall, p.mono)).abs() > CLOCK_TOLERANCE_MS) { return None; }
    let first = points.first()?;
    let last = points.last()?;
    let span = last.sample.observed_at.saturating_sub(first.sample.observed_at);
    if span < MIN_SPAN_MS { return None; }
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.sample.used_pct + 0.001 < a.sample.used_pct || b.sample.resets_at.abs_diff(a.sample.resets_at) > RESET_TOLERANCE_MS { return None; }
    }
    let mut paused = false;
    let mut flat_start = 0usize;
    for end in 1..points.len() {
        while points[end].sample.used_pct - points[flat_start].sample.used_pct > FLAT_EPS { flat_start += 1; }
        if points[end].sample.observed_at.saturating_sub(points[flat_start].sample.observed_at) >= PAUSE_MS { paused = true; break; }
    }
    if paused { return None; }
    let mut chunk_rates = Vec::with_capacity(3);
    for chunk in 0..3u64 {
        let lo = first.sample.observed_at + span * chunk / 3;
        let hi = first.sample.observed_at + span * (chunk + 1) / 3;
        let part: Vec<_> = points.iter().filter(|p| p.sample.observed_at >= lo && p.sample.observed_at <= hi).collect();
        if part.len() < 2 { return None; }
        let dt = part.last().unwrap().sample.observed_at.saturating_sub(part.first().unwrap().sample.observed_at);
        if dt == 0 { return None; }
        chunk_rates.push((part.last().unwrap().sample.used_pct - part.first().unwrap().sample.used_pct) / dt as f64);
    }
    let mean = chunk_rates.iter().sum::<f64>() / chunk_rates.len() as f64;
    let low = chunk_rates.iter().copied().fold(f64::INFINITY, f64::min);
    let high = chunk_rates.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if mean <= 0.0 || high - low > mean * MAX_CHUNK_RATE_SPREAD { return None; }
    let gain = last.sample.used_pct - first.sample.used_pct;
    if !gain.is_finite() || gain < MIN_GAIN { return None; }
    let mut slope = gain * SAFETY_FACTOR / span as f64;
    let mut changes = Vec::new();
    for pair in points.windows(2) {
        if pair[1].sample.used_pct > pair[0].sample.used_pct + 0.001 { changes.push(pair[1]); }
    }
    if changes.len() >= 2 {
        let first_change = changes[0];
        let last_change = changes[changes.len() - 1];
        let change_span = last_change.sample.observed_at.saturating_sub(first_change.sample.observed_at);
        let change_gain = last_change.sample.used_pct - first_change.sample.used_pct;
        if change_span > 0 && change_gain > 0.0 { slope = change_gain * SAFETY_FACTOR / change_span as f64; }
    }
    let horizon = (100.0 - last.sample.used_pct) / slope;
    if !horizon.is_finite() || horizon < 0.0 || horizon > (span * HORIZON_SPAN_NUM / HORIZON_SPAN_DEN) as f64 { return None; }
    let at = last.sample.observed_at.saturating_add(horizon.round() as u64);
    if at <= wall || at.saturating_add(ROUNDING_MARGIN_MS) >= latest.resets_at { return None; }
    Some(at)
}

#[derive(Default)]
pub struct UsageStore { series: BTreeMap<Key, UsageSeries> }
impl UsageStore {
    pub fn insert(&mut self, sample: EventUsage, now: u64) -> bool {
        self.insert_scoped_clock(sample, None, "00000000000000000000000000000000".into(), now, now)
    }
    pub fn insert_scoped(&mut self, sample: EventUsage, account: Option<String>, root: String, now: u64) -> bool {
        self.insert_scoped_clock(sample, account, root, now, now)
    }
    pub fn insert_scoped_clock(&mut self, sample: EventUsage, account: Option<String>, root: String, wall: u64, mono: u64) -> bool {
        if !sample.used_pct.is_finite() || !(0.0..=100.0).contains(&sample.used_pct)
            || sample.observed_at>wall || sample.observed_at<946684800000 || sample.resets_at<946684800000
            || sample.resets_at>4102444800000 || root.len()!=32
            || !root.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()) {return false;}
        if account.as_ref().is_some_and(|id|id.len()!=32||!id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())) {return false;}
        let key=(sample.provider,sample.window,account,root);
        if let Some(old)=self.series.get(&key) {
            // One from the future (more than a minute) was taken before the clock was set back: it is not the newer one.
            if sample.observed_at<=old.latest.observed_at&&old.latest.observed_at<=wall.saturating_add(60000) {return false;}
        }
        if !self.series.contains_key(&key)&&self.series.len()>=16 {return false;}
        let series=self.series.entry(key).or_insert_with(||UsageSeries{latest:sample.clone(),points:VecDeque::new()});
        if let Some(last)=series.points.back() {
            let clock_changed=(clock_offset(wall,mono)-clock_offset(last.wall,last.mono)).abs()>CLOCK_TOLERANCE_MS;
            let reset_or_drop=sample.resets_at.abs_diff(series.latest.resets_at)>RESET_TOLERANCE_MS||sample.used_pct+0.001<series.latest.used_pct;
            if clock_changed||reset_or_drop {series.points.clear();}
        }
        if let Some(last)=series.points.back_mut() {
            if sample.observed_at.saturating_sub(last.sample.observed_at)<MIN_POINT_GAP_MS {
                last.sample.used_pct=sample.used_pct;
                last.sample.resets_at=sample.resets_at;
                last.wall=wall;
                last.mono=mono;
                series.latest=sample;
                return true;
            }
        }
        series.points.push_back(UsagePoint{sample:sample.clone(),wall,mono});
        let cutoff=sample.observed_at.saturating_sub(HISTORY_MS);
        let first_inside=series.points.iter().position(|p|p.sample.observed_at>cutoff).unwrap_or(series.points.len());
        if first_inside>0 {series.points.drain(..first_inside-1);}
        while series.points.len()>MAX_POINTS {series.points.pop_front();}
        series.latest=sample;
        true
    }
    pub fn snapshot(&self, now:u64)->Vec<SnapshotLimit> {
        self.series.iter().map(|((provider,window,account,root),s)|SnapshotLimit{
            provider:*provider,window:*window,account_id:account.clone(),root_id:root.clone(),used_pct:s.latest.used_pct,
            resets_at:s.latest.resets_at,observed_at:s.latest.observed_at,stale:now.saturating_sub(s.latest.observed_at)>=1800000,
        }).collect()
    }
    pub fn runouts_at(&self, wall: u64, mono: u64) -> Vec<UsageRunout> {
        self.series.iter().filter_map(|((provider,window,account,root),series)| {
            estimate(series,wall,mono).map(|runout_at|UsageRunout{
                provider:*provider,window:*window,account_id:account.clone(),root_id:root.clone(),runout_at,
            })
        }).collect()
    }
    pub fn next_stale_at(&self,now:u64)->Option<u64> {
        self.series.values().map(|s|s.latest.observed_at.saturating_add(1800000)).filter(|t|*t>now).min()
    }
    pub fn next_change_at(&self, wall: u64, mono: u64) -> Option<u64> {
        self.series.values().flat_map(|s| {
            let runout=estimate(s,wall,mono).unwrap_or(u64::MAX);
            [s.latest.observed_at.saturating_add(1800000),s.latest.observed_at.saturating_add(FRESH_MS),s.latest.resets_at,runout]
        }).filter(|t|*t>wall&&*t!=u64::MAX).min()
    }
}
