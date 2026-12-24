//! A subagent can have subagents. One that waits keeps everybody above it.
use collector::contracts::snapshot::AgentState;
use collector::contracts::AgentEvent;
use collector::{Collector, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;
fn hex(n: u32) -> String { format!("{n:032x}") }
fn event(kind: &str, id: u32, parent: Option<u32>) -> AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"claude","instance":hex(id),"parent":parent.map(hex),"root_id":hex(9),
        "account_id":null,"session_id":null,"turn_id":null,"request_id":null,"host":"cli","kind":kind,
        "source":"hook","confidence":"exact","t":NOW})).unwrap()
}

#[test]
fn a_waiting_grandchild_survives_a_quiet_main_session() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        event("session_start", 1, None), event("turn_start", 1, None),
        event("session_start", 2, Some(1)), event("turn_start", 2, Some(1)),
        event("session_start", 3, Some(2)), event("needs_permission", 3, Some(2)),
    ] { collector.ingest(e).unwrap(); }
    for _ in 0..40 { clock.advance(60_000); collector.tick(); }
    let snapshot = collector.snapshot();
    assert_eq!(snapshot.attention.needs_you, 1);
    assert!(snapshot.agents.iter().any(|a| a.id == hex(3) && a.state == AgentState::NeedsYou));
    assert_eq!(snapshot.agents.len(), 3, "its parent and its main session stay with it");
}
