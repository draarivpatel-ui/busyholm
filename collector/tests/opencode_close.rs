//! OpenCode closes after deletion and unknown answers. The events here use the same source and
//! confidence the OpenCode adapter emits, with invented ids.

use collector::contracts::snapshot::AgentState;
use collector::contracts::{AgentEvent, Validate};
use collector::{Clock, Collector, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;

fn hex(n: u64) -> String {
    format!("{n:032x}")
}

fn event(kind: &str, instance: u64, request: Option<u64>, t: u64) -> AgentEvent {
    serde_json::from_value(json!({
        "v": 1,
        "agent": "opencode",
        "instance": hex(instance),
        "parent": null,
        "root_id": hex(9),
        "account_id": null,
        "session_id": null,
        "turn_id": null,
        "request_id": request.map(hex),
        "host": "cli",
        "kind": kind,
        "source": "plugin",
        "confidence": "exact",
        "t": t,
    }))
    .expect("event shape")
}

#[test]
fn deleting_an_opencode_session_clears_its_open_wait() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(event("session_start", 1, None, NOW)).unwrap();
    clock.advance(3000);
    c.ingest(event("turn_start", 1, None, NOW)).unwrap();
    c.ingest(event("needs_permission", 1, Some(77), NOW)).unwrap();
    assert_eq!(c.snapshot().attention.needs_you, 1);
    c.ingest(event("session_end", 1, None, NOW)).unwrap();
    let snap = c.snapshot();
    snap.validate().unwrap();
    assert_eq!(snap.attention.needs_you, 0, "deletion must clear the alert");
    assert!(snap.agents.is_empty(), "a deleted session must not stay listed: {:?}", snap.agents.iter().map(|a| a.state).collect::<Vec<_>>());
}

#[test]
fn an_answer_for_a_session_the_collector_does_not_know_creates_nobody() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(event("answered", 1, Some(77), NOW)).unwrap();
    let snap = c.snapshot();
    snap.validate().unwrap();
    assert!(snap.agents.is_empty(), "the late answer created a resident: {:?}", snap.agents.iter().map(|a| a.state).collect::<Vec<_>>());
    assert_eq!(snap.attention.needs_you, 0);

    c.ingest(event("needs_permission", 1, Some(77), NOW)).unwrap();
    let snap = c.snapshot();
    assert!(snap.agents.is_empty(), "the matching late ask created a resident: {:?}", snap.agents.iter().map(|a| a.state).collect::<Vec<_>>());
    assert_eq!(snap.attention.needs_you, 0);
}

#[test]
fn an_answer_for_a_known_opencode_session_still_clears_its_alert() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(event("session_start", 1, None, NOW)).unwrap();
    clock.advance(3000);
    c.ingest(event("turn_start", 1, None, NOW)).unwrap();
    c.ingest(event("needs_permission", 1, Some(77), NOW)).unwrap();
    assert_eq!(c.snapshot().attention.needs_you, 1);
    c.ingest(event("answered", 1, Some(77), NOW)).unwrap();
    let snap = c.snapshot();
    assert_eq!(snap.attention.needs_you, 0);
    assert_eq!(snap.agents[0].state, AgentState::Working, "the turn itself continues after its question closes");
}

/// OpenCode waits for a usage limit in the middle of its turn and then goes on by itself.
#[test]
fn a_usage_limit_of_opencode_shows_until_the_model_answers_or_the_turn_is_over() {
    for (after, state) in [("heartbeat", AgentState::Working), ("turn_end", AgentState::YourTurn), ("turn_interrupted", AgentState::YourTurn), ("error", AgentState::Error)] {
        for told in [true, false] {
            let clock = Arc::new(FakeClock::new(NOW));
            let mut c = Collector::new(clock.clone(), 7);
            let mut say = |kind: &str| {
                clock.advance(3000);
                let out = c.ingest(event(kind, 1, None, clock.now_ms())).unwrap();
                for o in &out { if let collector::CollectorOutput::Moment(m) = o { m.validate().unwrap(); } }
                let snap = c.snapshot();
                snap.validate().unwrap();
                snap.agents[0].state
            };
            // Busyholm may come back in the middle of the wait and never hear of the start.
            if told { assert_eq!(say("turn_start"), AgentState::Working); }
            assert_eq!(say("limit_hit"), AgentState::Limited);
            assert_eq!(say("limit_hit"), AgentState::Limited, "said again");
            assert_eq!(say("turn_start"), AgentState::Limited, "the next attempt may meet the same limit");
            assert_eq!(say(after), state, "{after}");
        }
    }
}

/// A retry that waits for a limit must not close a permission or question that is still open.
#[test]
fn an_opencode_limit_hit_does_not_replace_an_open_wait() {
    for ask in ["needs_permission", "needs_answer"] {
        let clock = Arc::new(FakeClock::new(NOW));
        let mut c = Collector::new(clock.clone(), 7);
        c.ingest(event("session_start", 1, None, clock.now_ms())).unwrap();
        clock.advance(1000);
        c.ingest(event("turn_start", 1, None, clock.now_ms())).unwrap();
        clock.advance(1000);
        c.ingest(event(ask, 1, Some(77), clock.now_ms())).unwrap();
        assert_eq!(c.snapshot().attention.needs_you, 1);
        clock.advance(1000);
        c.ingest(event("limit_hit", 1, None, clock.now_ms())).unwrap();
        let snap = c.snapshot();
        snap.validate().unwrap();
        assert_eq!(snap.agents[0].state, AgentState::NeedsYou, "{ask} must stay visible");
        assert_eq!(snap.attention.needs_you, 1, "{ask} must still count as open");
        clock.advance(1000);
        c.ingest(event("answered", 1, Some(77), clock.now_ms())).unwrap();
        assert_eq!(c.snapshot().agents[0].state, AgentState::Working);

        let rebuilt_clock = Arc::new(FakeClock::new(NOW + 2000));
        let mut rebuilt = Collector::new(rebuilt_clock, 7);
        rebuilt.rebuild(vec![
            event("turn_start", 1, None, NOW),
            event(ask, 1, Some(77), NOW + 1000),
            event("limit_hit", 1, None, NOW + 2000),
        ]).unwrap();
        let snap = rebuilt.snapshot();
        snap.validate().unwrap();
        assert_eq!(snap.agents[0].state, AgentState::NeedsYou, "a rebuild must keep the open {ask}");
    }
}

/// A live OpenCode limit is repeated by its plugin. When that repeat stops, the resident must not
/// stay limited for ever, but a repeat after the quiet time starts the wait again.
#[test]
fn an_opencode_limit_without_a_repeat_fades_and_a_later_repeat_returns() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(event("session_start", 1, None, clock.now_ms())).unwrap();
    clock.advance(1000);
    c.ingest(event("limit_hit", 1, None, clock.now_ms())).unwrap();
    assert_eq!(c.snapshot().agents[0].state, AgentState::Limited);

    for _ in 0..15 {
        clock.advance(40000);
        c.ingest(event("limit_hit", 1, None, clock.now_ms())).unwrap();
        assert_eq!(c.snapshot().agents[0].state, AgentState::Limited, "a repeat every 40 s keeps the live wait");
    }

    clock.advance(181000);
    c.tick();
    let snap = c.snapshot();
    snap.validate().unwrap();
    assert_eq!(snap.agents[0].state, AgentState::Unknown, "181 s without a repeat ends the limit sign");

    clock.advance(1000);
    c.ingest(event("limit_hit", 1, None, clock.now_ms())).unwrap();
    assert_eq!(c.snapshot().agents[0].state, AgentState::Limited, "a later repeat is a live wait again");
}

/// A restored OpenCode alert is only a memory of the process that asked. A limit repeat from the
/// process that carries the session now proves that this process is not holding that question open.
#[test]
fn a_restored_opencode_wait_does_not_hide_a_new_limit_but_a_confirmed_one_does() {
    for confirmed in [false, true] {
        let clock = Arc::new(FakeClock::new(NOW));
        let mut original = Collector::new(clock.clone(), 7);
        original.ingest(event("session_start", 1, None, clock.now_ms())).unwrap();
        clock.advance(1000);
        original.ingest(event("turn_start", 1, None, clock.now_ms())).unwrap();
        clock.advance(1000);
        original.ingest(event("needs_permission", 1, Some(77), clock.now_ms())).unwrap();
        let pending = original.pending_alerts();

        let mut c = Collector::new(clock.clone(), 7);
        c.restore_pending(pending).unwrap();
        assert_eq!(c.snapshot().agents[0].state, AgentState::NeedsYou);
        if confirmed {
            clock.advance(1000);
            c.ingest(event("needs_permission", 1, Some(77), clock.now_ms())).unwrap();
            assert_eq!(c.snapshot().agents[0].state, AgentState::NeedsYou);
        }
        clock.advance(1000);
        c.ingest(event("limit_hit", 1, None, clock.now_ms())).unwrap();
        let expected = if confirmed { AgentState::NeedsYou } else { AgentState::Limited };
        assert_eq!(c.snapshot().agents[0].state, expected, "confirmed={confirmed}");
    }
}

/// Two overlapping requests survive a collector restart. The visible one stays in the v1 file an
/// older Busyholm can read; the one behind it comes back from the sidecar.
#[test]
fn a_restart_brings_back_every_open_opencode_request() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut original = Collector::new(clock.clone(), 7);
    original.ingest(event("session_start", 1, None, clock.now_ms())).unwrap();
    clock.advance(1000);
    original.ingest(event("turn_start", 1, None, clock.now_ms())).unwrap();
    clock.advance(1000);
    original.ingest(event("needs_permission", 1, Some(70), clock.now_ms())).unwrap();
    clock.advance(1000);
    original.ingest(event("needs_answer", 1, Some(71), clock.now_ms())).unwrap();
    assert_eq!(original.snapshot().agents[0].request_id, Some(hex(71)));

    let visible = original.pending_alerts();
    visible.validate().unwrap();
    assert_eq!(visible.alerts.len(), 1, "the older file format keeps one visible alert for the session");
    let open = original.pending_open();
    open.validate().unwrap();
    let open_json = serde_json::to_value(&open).unwrap();
    assert_eq!(open_json["visible"].as_array().map(Vec::len), Some(1), "the complete file repeats the keyed visible request");
    let visible71 = hex(71);
    assert_eq!(open_json["visible"][0]["request_id"].as_str(), Some(visible71.as_str()));
    assert_eq!(open.entries.len(), 1);
    assert_eq!(open.entries[0].request_id, hex(70));

    let wire = serde_json::to_string(&visible).unwrap();
    assert!(!wire.contains(&hex(70)), "the hidden prompt is not written into the v1 file older versions read");
    let disk_visible: collector::contracts::pending_alerts::PendingAlerts = serde_json::from_str(&wire).unwrap();
    assert!(disk_visible.open.is_empty());
    let mut disk = Collector::new(clock.clone(), 7);
    disk.restore_pending(disk_visible).unwrap();
    disk.restore_open(open).unwrap();
    assert_eq!(disk.pending_open().entries.len(), 1, "the sidecar restores what the v1 file cannot hold");

    assert_eq!(disk.snapshot().attention.needs_you, 1);
    clock.advance(1000);
    disk.ingest(event("answered", 1, Some(71), clock.now_ms())).unwrap();
    let snap = disk.snapshot();
    assert_eq!(snap.attention.needs_you, 1, "the older request is still open after the newer answer");
    assert_eq!(snap.agents[0].state, AgentState::NeedsYou);
    assert_eq!(snap.agents[0].request_id, Some(hex(70)));
    assert_eq!(snap.agents[0].reason, Some(collector::contracts::common::NeedsYouReason::Permission));
    assert_eq!(snap.agents[0].since, NOW + 2000, "the older request keeps its own age after it is revealed");
    assert!(snap.agents[0].started_at <= snap.agents[0].since, "the session start moves back with the older request");
    clock.advance(1000);
    disk.ingest(event("answered", 1, Some(70), clock.now_ms())).unwrap();
    let snap = disk.snapshot();
    assert_eq!(snap.attention.needs_you, 0);
    assert_eq!(snap.agents[0].state, AgentState::Working);
}

/// At the resident limit a new open question replaces only the oldest finished row. Rows still
/// working, waiting, limited or holding an unseen error are not the victim.
#[test]
fn a_new_question_at_the_limit_evicts_only_the_oldest_finished_row() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    for n in 1..=64 {
        c.ingest(event("session_start", n, None, clock.now_ms())).unwrap();
        clock.advance(10);
        c.ingest(event("turn_start", n, None, clock.now_ms())).unwrap();
        clock.advance(10);
        c.ingest(event("turn_end", n, None, clock.now_ms())).unwrap();
        clock.advance(10);
    }
    assert_eq!(c.snapshot().agents.len(), 64);
    clock.advance(1000);
    c.ingest(event("needs_answer", 65, Some(88), clock.now_ms())).unwrap();
    let snap = c.snapshot();
    assert_eq!(snap.agents.len(), 64, "the hard row limit did not move");
    assert_eq!(snap.attention.needs_you, 1, "the new question opened");
    assert!(!snap.agents.iter().any(|a|a.id==hex(1)), "the oldest finished session left");
    assert!(snap.agents.iter().any(|a|a.id==hex(2)), "the next finished session stays until it is needed");
    assert!(snap.agents.iter().any(|a|a.id==hex(65)), "the asking session is present");

    // If nothing finished, the same new question is still refused.
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    for n in 1..=64 {
        c.ingest(event("session_start", n, None, clock.now_ms())).unwrap();
        c.ingest(event("turn_start", n, None, clock.now_ms())).unwrap();
    }
    let err = c.ingest(event("needs_answer", 65, Some(88), clock.now_ms())).unwrap_err();
    assert!(matches!(err, collector::CoreError::Capacity));
    assert_eq!(c.snapshot().agents.len(), 64);
}


/// A restored helper tied to its session only by `session_id` still counts as a helper beneath that
/// session. Evicting the finished session must not take the waiting helper with it, and exactly one
/// victim row leaves the list.
#[test]
fn eviction_does_not_take_a_restored_waiting_helper_with_its_session() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut original = Collector::new(clock.clone(), 7);
    let mut start = event("session_start", 2, None, clock.now_ms());
    start.session_id = Some(hex(1));
    original.ingest(start).unwrap();
    let mut ask = event("needs_permission", 2, Some(70), clock.now_ms());
    ask.session_id = Some(hex(1));
    original.ingest(ask).unwrap();
    let saved = original.pending_alerts();

    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.restore_pending(saved).unwrap();
    for n in 1..=1 {
        c.ingest(event("session_start", n, None, clock.now_ms())).unwrap();
        c.ingest(event("turn_start", n, None, clock.now_ms())).unwrap();
        c.ingest(event("turn_end", n, None, clock.now_ms())).unwrap();
    }
    for n in 10..=71 {
        c.ingest(event("session_start", n, None, clock.now_ms())).unwrap();
        c.ingest(event("turn_start", n, None, clock.now_ms())).unwrap();
        c.ingest(event("turn_end", n, None, clock.now_ms())).unwrap();
    }
    assert_eq!(c.snapshot().agents.len(), 64);
    let before: std::collections::BTreeSet<_> = c.snapshot().agents.iter().map(|a| a.id.clone()).collect();
    c.ingest(event("needs_answer", 100, Some(88), clock.now_ms())).unwrap();
    let snap = c.snapshot();
    let after: std::collections::BTreeSet<_> = snap.agents.iter().map(|a| a.id.clone()).collect();
    let missing: Vec<_> = before.difference(&after).collect();
    assert_eq!(missing.len(), 1, "exactly one victim row left: {missing:?}");
    assert!(after.contains(&hex(1)), "the finished session was not a leaf because the restored helper belongs beneath it");
    assert!(after.contains(&hex(2)), "the restored waiting helper stayed");
    assert!(after.contains(&hex(100)), "the new question opened");
    assert_eq!(snap.agents.len(), 64);
}


/// Making room is never a reason to evict when the new question cannot be represented: a seventeenth
/// connector has no place in the connector list.
#[test]
fn eviction_does_not_happen_for_a_question_without_connector_capacity() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    for root in 1..=16u64 {
        for row in 0..4u64 {
            let id = root * 10 + row;
            let mut start = event("session_start", id, None, clock.now_ms());
            start.root_id = hex(1000 + root);
            c.ingest(start).unwrap();
            let mut turn = event("turn_start", id, None, clock.now_ms());
            turn.root_id = hex(1000 + root);
            c.ingest(turn).unwrap();
            let mut end = event("turn_end", id, None, clock.now_ms());
            end.root_id = hex(1000 + root);
            c.ingest(end).unwrap();
        }
    }
    assert_eq!(c.snapshot().agents.len(), 64);
    let mut ask = event("needs_answer", 500, Some(88), clock.now_ms());
    ask.root_id = hex(1017);
    let err = c.ingest(ask).unwrap_err();
    assert!(matches!(err, collector::CoreError::Capacity));
    assert_eq!(c.snapshot().agents.len(), 64, "no finished row was pushed out for a question that cannot be represented");
    assert!(c.snapshot().agents.iter().any(|a| a.id == hex(10)), "even the oldest finished row stays");
}

/// Silence for ninety seconds is only an inferred end, not confirmation that a row finished. A newer
/// confirmed finished row is the victim instead.
#[test]
fn eviction_never_chooses_a_row_whose_end_was_only_inferred() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(event("session_start", 1, None, clock.now_ms())).unwrap();
    c.ingest(event("turn_start", 1, None, clock.now_ms())).unwrap();
    clock.advance(91_000);
    c.tick();
    let inferred = c.snapshot().agents.into_iter().find(|a| a.id == hex(1)).unwrap();
    assert_eq!(inferred.state, AgentState::YourTurn, "the silent row is finished only by inference");
    assert_eq!(inferred.confidence, collector::contracts::common::Confidence::Inferred);

    // This row finishes after the inferred state came into being, so the old age rule would choose
    // the inferred row first. It is still not a confirmed finished row and must not be the victim.
    c.ingest(event("session_start", 2, None, clock.now_ms())).unwrap();
    c.ingest(event("turn_start", 2, None, clock.now_ms())).unwrap();
    c.ingest(event("turn_end", 2, None, clock.now_ms())).unwrap();
    for n in 3..=64 {
        c.ingest(event("needs_permission", n, Some(n), clock.now_ms())).unwrap();
    }
    assert_eq!(c.snapshot().agents.len(), 64);

    c.ingest(event("needs_answer", 65, Some(88), clock.now_ms())).unwrap();
    let snap = c.snapshot();
    assert!(snap.agents.iter().any(|a| a.id == hex(1)), "the inferred-finished row must stay");
    assert!(!snap.agents.iter().any(|a| a.id == hex(2)), "the confirmed finished row was the one victim");
    assert!(snap.agents.iter().any(|a| a.id == hex(65)), "the new question opened");
}



/// The ordering surfaces share comes from the collector, not the wall clock. A close after a rollback
/// has an older wall time and still a newer order.
#[test]
fn collector_message_order_does_not_follow_the_wall_clock_backwards() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    let mut orders = Vec::new();
    for kind in ["session_start", "turn_start", "needs_permission"] {
        let request = if kind == "needs_permission" { Some(77) } else { None };
        for out in c.ingest(event(kind, 1, request, clock.now_ms())).unwrap() {
            match out {
                collector::CollectorOutput::Moment(m) => orders.push(m.order.expect("moment order")),
                collector::CollectorOutput::Snapshot(s) => orders.push(s.order.expect("snapshot order")),
                _ => {}
            }
        }
        clock.advance(10);
    }
    assert!(!orders.is_empty());
    assert!(orders.windows(2).all(|w| w[0] < w[1]), "orders strictly increase: {orders:?}");
    let before = *orders.iter().max().unwrap();

    clock.set_wall(NOW - 7200000);
    let mut after = Vec::new();
    let mut answered_t = None;
    for out in c.ingest(event("answered", 1, Some(77), clock.now_ms())).unwrap() {
        match out {
            collector::CollectorOutput::Moment(m) => {
                if matches!(m.kind, collector::contracts::moment::MomentKind::Answered) { answered_t = Some(m.t); }
                after.push(m.order.expect("moment order"));
            }
            collector::CollectorOutput::Snapshot(s) => after.push(s.order.expect("snapshot order")),
            _ => {}
        }
    }
    assert!(!after.is_empty());
    assert!(after.iter().all(|o| *o > before), " rollback must not lower order: before={before} after={after:?}");
    assert_eq!(answered_t, Some(NOW - 7200000), "wall time itself did go back");
}
