//! The first turn after the hooks of Codex were trusted: Codex 0.180.0 sends start, prompt and stop in one moment, each
//! from its own process, so they arrive in any order. The turn id tells which turn is over.
use collector::contracts::{snapshot::AgentState, AgentEvent};
use collector::{Collector, CollectorOutput, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;
fn hex(n: u32) -> String { format!("{n:032x}") }
fn event(kind: &str, turn: Option<u32>, source: &str) -> AgentEvent {
    let mut event = json!({"v":1,"agent":"codex","instance":hex(1),"parent":null,"root_id":hex(9),
        "account_id":null,"session_id":null,"turn_id":turn.map(hex),"request_id":null,"host":"cli","kind":kind,
        "source":source,"confidence":"exact","t":NOW});
    if source == "log" { event["et"] = json!(NOW); }
    serde_json::from_value(event).unwrap()
}

#[test]
fn a_first_turn_that_is_over_shows_as_finished_in_whatever_order_its_hooks_arrive() {
    let hooks = [("session_start", None), ("turn_start", Some(1)), ("turn_end", Some(1))];
    for end in ["turn_end", "turn_interrupted"] {
        for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let clock = Arc::new(FakeClock::new(NOW));
            let mut collector = Collector::new(clock.clone(), 17);
            let mut ends = 0;
            let mut take = |collector: &mut Collector, event| ends += collector.ingest(event).unwrap().iter()
                .filter(|out| matches!(out, CollectorOutput::Moment(m) if serde_json::to_value(m.kind).unwrap() == "turn_end")).count();
            for (kind, turn) in order.map(|n| hooks[n]) {
                take(&mut collector, event(if kind == "turn_end" { end } else { kind }, turn, "hook"));
                clock.advance(5);
            }
            // The rollout tells the same turn again a moment later.
            for (kind, turn) in [("session_start", None), ("turn_start", Some(1)), (end, Some(1))] { take(&mut collector, event(kind, turn, "log")); }
            clock.advance(3_000);
            collector.tick();
            let state = |collector: &Collector| collector.snapshot().agents[0].state;
            assert_eq!(state(&collector), AgentState::YourTurn, "{end}, {order:?}");
            // A late copy changes nothing, the next prompt opens its turn.
            take(&mut collector, event("turn_start", Some(1), "hook"));
            assert_eq!(state(&collector), AgentState::YourTurn, "{end}, {order:?}");
            take(&mut collector, event("turn_start", Some(2), "hook"));
            assert_eq!(state(&collector), AgentState::Working, "{end}, {order:?}");
            take(&mut collector, event("turn_end", Some(2), "hook"));
            assert_eq!(state(&collector), AgentState::YourTurn, "{end}, {order:?}");
            assert_eq!(ends, if end == "turn_end" { 2 } else { 1 }, "each end counts once: {end}, {order:?}");
        }
    }
}
