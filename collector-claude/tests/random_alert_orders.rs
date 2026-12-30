//! Random causal alert orders checked against a small source-of-truth model.
//!
//! The model is deliberately simple: one Claude session, one turn at a time, at most one open
//! permission request. Every causal hook is delivered once; copies may arrive again late, a copy of
//! a blocked Stop can cross the permission request, the collector may be restarted, and the wall
//! clock may jump. Because every causal hook is present, an implementation that understands the
//! hook facts can match the model exactly. Cases where the facts themselves are ambiguous are in
//! `issue_37.rs`, not here.
//!
//! `FUZZ_CASES` defaults to 20,000. `FUZZ_SEED` chooses the set. Each case also has an independent
//! seed derived from its position, so two revisions can be compared seed by seed rather than by totals.

use std::io::Write as _;
use std::sync::Arc;

use busyholm_contracts::agent_event::{ErrorClass, EventDetail, EventKind, EventSource, StopReason};
use busyholm_contracts::common::{Confidence, Host, Tool, Version};
use busyholm_contracts::AgentEvent;
use collector::{Clock, Collector, FakeClock};
use collector_claude::dedup::Dedup;

const NOW: u64 = 1_791_806_400_000;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn hex(n: u64) -> String {
    format!("{n:032x}")
}

#[derive(Clone, Copy)]
struct Model {
    active: bool,
    waiting: bool,
}

#[derive(Clone, Copy)]
struct EvSpec {
    kind: EventKind,
    source: EventSource,
    turn: u64,
    stop_hook_active: Option<bool>,
    gap: u64,
    blocked_copy: bool,
}

#[derive(Clone)]
enum Action {
    Event(EvSpec),
    Restart,
    Jump { delta: i64, monotonic: bool },
}

#[derive(Clone)]
struct Step {
    action: Action,
    expect: Model,
    original: bool,
}

fn ev(kind: EventKind, turn: u64, gap: u64) -> EvSpec {
    EvSpec { kind, source: EventSource::Hook, turn, stop_hook_active: None, gap, blocked_copy: false }
}

fn detail_for(spec: &EvSpec) -> Option<EventDetail> {
    let mut detail = EventDetail {
        activity: None,
        error_class: None,
        notification: None,
        stop_reason: None,
        end_reason: None,
        resumed: false,
        codex_parent_hook: None,
        legacy_codex_request: None,
    };
    match spec.kind {
        EventKind::TurnEnd => {
            detail.stop_reason = Some(StopReason::EndTurn);
        }
        EventKind::TurnInterrupted => detail.stop_reason = Some(StopReason::Interrupted),
        EventKind::Error => detail.error_class = Some(ErrorClass::Unknown),
        _ => return None,
    }
    Some(detail)
}

fn make_event(spec: &EvSpec, t: u64) -> AgentEvent {
    let instance = hex(1);
    AgentEvent {
        v: Version,
        agent: Tool::Claude,
        instance: instance.clone(),
        parent: None,
        root_id: hex(9),
        account_id: None,
        session_id: Some(instance),
        turn_id: Some(hex(1000 + spec.turn)),
        request_id: None,
        host: Host::Cli,
        kind: spec.kind,
        source: spec.source,
        confidence: Confidence::Exact,
        t,
        et: (spec.source == EventSource::Log).then_some(t),
        detail: detail_for(spec),
        usage: None,
        limit: None,
        tokens_delta: None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Start,
    Wait,
    Answer,
    FinishNormal,
    FinishBlocked,
    FinishContinuation,
    Fail,
}

fn push_event(steps: &mut Vec<Step>, spec: EvSpec, expect: Model) {
    steps.push(Step { action: Action::Event(spec), expect, original: true });
}

fn gen_case(r: &mut Rng) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut model = Model { active: false, waiting: false };
    let mut turn = 0u64;
    let mut blocked = false;
    let mut copy_blocked_after_wait = false;
    let nops = 14 + r.below(24);

    // Every case starts a turn so the alert checks have a live session from the first step.
    turn += 1;
    model.active = true;
    push_event(&mut steps, ev(EventKind::TurnStart, turn, r.below(300)), model);

    for _ in 0..nops {
        if r.chance(3) {
            steps.push(Step { action: Action::Restart, expect: model, original: false });
        }
        if r.chance(5) {
            let forward = r.chance(75);
            let monotonic = forward && r.chance(45);
            let magnitude = 1_000 + r.below(3 * 3_600_000);
            let delta = if forward { magnitude as i64 } else { -(magnitude as i64) };
            steps.push(Step { action: Action::Jump { delta, monotonic }, expect: model, original: false });
        }

        let mut ops = Vec::new();
        if !model.active {
            ops.extend([Op::Start, Op::Start, Op::Start, Op::Start]);
        }
        if model.active && !model.waiting {
            ops.extend([Op::Wait, Op::Wait, Op::Wait, Op::Wait, Op::Wait]);
            ops.extend([Op::Fail, Op::Fail]);
            if blocked {
                ops.extend([Op::FinishContinuation, Op::FinishContinuation, Op::FinishContinuation, Op::FinishContinuation]);
            } else {
                ops.extend([Op::FinishNormal, Op::FinishNormal, Op::FinishNormal]);
                ops.extend([Op::FinishBlocked, Op::FinishBlocked]);
            }
        }
        if model.waiting {
            ops.extend([Op::Answer, Op::Answer, Op::Answer, Op::Answer, Op::Answer, Op::Answer]);
        }
        if ops.is_empty() {
            continue;
        }
        let op = ops[r.below(ops.len() as u64) as usize];
        let gap = match r.below(100) {
            0..=69 => r.below(800),
            70..=92 => 800 + r.below(8_000),
            _ => 8_000 + r.below(90_000),
        };
        match op {
            Op::Start => {
                turn += 1;
                blocked = false;
                copy_blocked_after_wait = false;
                model.active = true;
                model.waiting = false;
                push_event(&mut steps, ev(EventKind::TurnStart, turn, gap), model);
            }
            Op::Wait => {
                model.waiting = true;
                push_event(&mut steps, ev(EventKind::NeedsPermission, turn, gap), model);
                if copy_blocked_after_wait && r.chance(80) {
                    let mut copy = ev(EventKind::TurnEnd, turn, 20 + r.below(500));
                    copy.stop_hook_active = Some(false);
                    copy.blocked_copy = true;
                    steps.push(Step { action: Action::Event(copy), expect: model, original: false });
                    copy_blocked_after_wait = false;
                }
            }
            Op::Answer => {
                model.waiting = false;
                push_event(&mut steps, ev(EventKind::Answered, turn, gap), model);
            }
            Op::FinishNormal => {
                model.active = false;
                let mut first = ev(EventKind::TurnEnd, turn, gap);
                first.stop_hook_active = Some(false);
                push_event(&mut steps, first, model);
                if r.chance(35) {
                    let mut copy = first;
                    copy.source = EventSource::Log;
                    copy.gap = r.below(200);
                    let before = r.chance(35);
                    let pos = steps.len() - 1;
                    let step = Step { action: Action::Event(copy), expect: model, original: false };
                    if before {
                        steps.insert(pos, step);
                    } else {
                        steps.push(step);
                    }
                }
            }
            Op::FinishBlocked => {
                blocked = true;
                copy_blocked_after_wait = true;
                let mut first = ev(EventKind::TurnEnd, turn, gap);
                first.stop_hook_active = Some(false);
                push_event(&mut steps, first, model);
            }
            Op::FinishContinuation => {
                model.active = false;
                blocked = false;
                copy_blocked_after_wait = false;
                let mut last = ev(EventKind::TurnEnd, turn, gap);
                last.stop_hook_active = Some(true);
                push_event(&mut steps, last, model);
            }
            Op::Fail => {
                model.active = false;
                model.waiting = false;
                blocked = false;
                copy_blocked_after_wait = false;
                let kind = if r.chance(70) { EventKind::Error } else { EventKind::TurnInterrupted };
                push_event(&mut steps, ev(kind, turn, gap), model);
            }
        }
    }

    // Independent copies of any hook can be repeated, sometimes only after later events. A copy is
    // placed after its original but never before it; its expectation is the model at that later place.
    let mut inserts: Vec<(usize, EvSpec)> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let Action::Event(spec) = &step.action else { continue };
        if step.original && spec.kind == EventKind::TurnEnd && r.chance(28) {
            let pos = i + 1 + r.below((steps.len() - i) as u64) as usize;
            inserts.push((pos.min(steps.len()), *spec));
        }
    }
    inserts.sort_by_key(|(pos, _)| *pos);
    let mut out = Vec::with_capacity(steps.len() + inserts.len());
    let mut at = 0usize;
    for pos in 0..=steps.len() {
        while at < inserts.len() && inserts[at].0 == pos {
            let expect = if pos == 0 { steps[0].expect } else { steps[pos - 1].expect };
            out.push(Step { action: Action::Event(inserts[at].1), expect, original: false });
            at += 1;
        }
        if pos < steps.len() {
            out.push(steps[pos].clone());
        }
    }
    out
}

fn case_seed(seed: u64, case: u64) -> u64 {
    // Each case is independently reproducible as its own seed, while one CI seed still chooses the whole set.
    seed ^ (case + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

#[test]
fn random_alert_orders_match_the_simple_model() {
    let seed = env_u64("FUZZ_SEED", 37);
    let cases = env_u64("FUZZ_CASES", 20_000);
    let mut total_steps = 0u64;
    let mut restarts = 0u64;
    let mut jumps = 0u64;
    let mut copies = 0u64;
    let mut blocked_copy_cases = 0u64;
    let mut violating_cases = 0u64;
    let mut violations = 0u64;
    let mut vector = String::new();

    for case in 0..cases {
        let mut case_rng = Rng(case_seed(seed, case as u64));
        let steps = gen_case(&mut case_rng);
        let clock = Arc::new(FakeClock::new(NOW));
        let mut dedup = Dedup::new();
        let mut collector = Collector::new(clock.clone(), 17);
        let mut history: Vec<(AgentEvent, Option<bool>)> = Vec::new();
        let mut case_violations = 0u64;
        let mut saw_blocked_copy = false;
        let mut log = String::new();

        for (index, step) in steps.iter().enumerate() {
            total_steps += 1;
            match &step.action {
                Action::Restart => {
                    restarts += 1;
                    let mut fresh_dedup = Dedup::new();
                    let mut fresh_collector = Collector::new(clock.clone(), 17);
                    for (old, active) in &history {
                        if fresh_dedup.admit_at_with(old, clock.monotonic_ms(), *active) {
                            fresh_collector.ingest(old.clone()).expect("valid replay event");
                        }
                    }
                    dedup = fresh_dedup;
                    collector = fresh_collector;
                    log.push_str(&format!("  {index}: restart\n"));
                }
                Action::Jump { delta, monotonic } => {
                    jumps += 1;
                    if *monotonic && *delta > 0 {
                        clock.advance(*delta as u64);
                    } else {
                        let now = clock.now_ms() as i128 + *delta as i128;
                        clock.set_wall(now.max(1) as u64);
                    }
                    log.push_str(&format!("  {index}: clock jump {delta} monotonic={monotonic}\n"));
                }
                Action::Event(spec) => {
                    if !step.original {
                        copies += 1;
                        if spec.blocked_copy {
                            saw_blocked_copy = true;
                        }
                    }
                    clock.advance(spec.gap);
                    let event = make_event(spec, clock.now_ms());
                    log.push_str(&format!(
                        "  {index}: {:?} turn={} active={:?} original={} expect_waiting={}\n",
                        spec.kind, spec.turn, spec.stop_hook_active, step.original, step.expect.waiting
                    ));
                    if dedup.admit_at_with(&event, clock.monotonic_ms(), spec.stop_hook_active) {
                        collector.ingest(event.clone()).expect("valid event");
                    }
                    history.push((event, spec.stop_hook_active));
                }
            }
            collector.tick();
            let waiting = collector.snapshot().attention.needs_you;
            let expected = u8::from(step.expect.waiting);
            if waiting != expected {
                case_violations += 1;
                if case_violations == 1 {
                    log.push_str(&format!("  VIOLATION at {index}: model waiting={expected}, collector waiting={waiting}\n"));
                }
            }
        }
        vector.push(char::from_digit(case_violations.min(15) as u32, 16).unwrap());
        if saw_blocked_copy {
            blocked_copy_cases += 1;
        }
        if case_violations != 0 {
            violating_cases += 1;
            violations += case_violations;
            if violating_cases <= 3 {
                eprintln!("seed {seed} case {case}: {case_violations} waiting-state violations\n{log}");
            }
        }
    }

    let mut out = std::io::stdout().lock();
    writeln!(
        out,
        "random-alert-orders seed={seed} cases={cases} steps={total_steps} copies={copies} restarts={restarts} jumps={jumps} blocked_copy_cases={blocked_copy_cases} violating_cases={violating_cases} violations={violations}"
    ).unwrap();
    writeln!(out, "random-alert-vector seed={seed} cases={cases} vector={vector}").unwrap();
    assert!(blocked_copy_cases > cases / 20, "the random stream did not exercise blocked Stop copies");
    assert_eq!(violating_cases, 0, "{violations} waiting-state violations in {violating_cases} cases");
}
