use collector::contracts::moment::MomentKind;
use collector::contracts::snapshot::AgentState;
use collector::contracts::AgentEvent;
use collector::{Collector, CollectorOutput, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;
fn hex(n: u32) -> String { format!("{n:032x}") }
fn event(kind: &str, id: u32, parent: Option<u32>, source: &str, request: Option<u32>) -> AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"opencode","instance":hex(id),"parent":parent.map(hex),"root_id":hex(9),
        "account_id":null,"session_id":null,"turn_id":null,"request_id":request.map(hex),"host":"cli","kind":kind,
        "source":source,"confidence":"exact","t":NOW})).unwrap()
}
fn plugin(kind: &str, id: u32, parent: Option<u32>) -> AgentEvent { event(kind, id, parent, "plugin", None) }
fn process_end(id: u32, parent: Option<u32>) -> AgentEvent { event("session_end", id, parent, "process", None) }
fn agent(collector: &Collector, id: u32) -> Option<collector::contracts::snapshot::SnapshotAgent> {
    collector.snapshot().agents.iter().find(|a| a.id == hex(id)).cloned()
}
fn working_seconds(collector: &Collector) -> u32 {
    collector.ledger().days.values().flat_map(|day| day.values()).map(|counts| counts.working_seconds).sum()
}
fn union_working_seconds(collector: &Collector) -> u32 {
    collector.ledger().day_totals.as_ref().map(|days| days.values().map(|day| day.working_seconds).sum()).unwrap_or(0)
}
fn sessions_count(collector: &Collector) -> u32 {
    collector.ledger().days.values().flat_map(|day| day.values()).map(|counts| counts.sessions).sum()
}

#[test]
fn a_working_child_outlives_the_end_of_its_parents_process() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None), plugin("turn_start", 1, None),
        plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
    ] { collector.ingest(e).unwrap(); }
    clock.advance(3000);
    collector.ingest(process_end(1, None)).unwrap();
    let snapshot = collector.snapshot();
    assert!(!snapshot.agents.iter().any(|a| a.id == hex(1)));
    let child = agent(&collector, 2).expect("the working child stays listed");
    assert_eq!(child.state, AgentState::Working);
    assert_eq!(child.parent, None, "it hangs on the next one up, here nobody");
}

#[test]
fn a_child_of_a_ended_process_keeps_its_own_state() {
    for (signal, expected) in [
        (None, AgentState::Starting),
        (Some("turn_start"), AgentState::Working),
        (Some("needs_permission"), AgentState::NeedsYou),
        (Some("limit_hit"), AgentState::Limited),
        (Some("turn_end"), AgentState::YourTurn),
    ] {
        let clock = Arc::new(FakeClock::new(NOW));
        let mut collector = Collector::new(clock.clone(), 17);
        collector.ingest(plugin("session_start", 1, None)).unwrap();
        collector.ingest(plugin("session_start", 2, Some(1))).unwrap();
        if let Some(kind) = signal {
            let request = (kind == "needs_permission").then_some(77);
            collector.ingest(event(kind, 2, Some(1), "plugin", request)).unwrap();
        }
        clock.advance(3000);
        collector.ingest(process_end(1, None)).unwrap();
        let child = agent(&collector, 2).unwrap_or_else(|| panic!("{signal:?} child missing"));
        assert_eq!(child.state, expected, "{signal:?}");
        assert_eq!(child.parent, None, "{signal:?}");
        if expected == AgentState::NeedsYou { assert_eq!(collector.snapshot().attention.needs_you, 1); }
    }
}

#[test]
fn a_grandchild_hangs_on_the_next_live_session_up() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None),
        plugin("session_start", 2, Some(1)),
        plugin("session_start", 3, Some(2)), plugin("turn_start", 3, Some(2)),
    ] { collector.ingest(e).unwrap(); }
    clock.advance(3000);
    collector.ingest(process_end(2, Some(1))).unwrap();
    let child = agent(&collector, 3).expect("the grandchild stays listed");
    assert_eq!(child.parent, Some(hex(1)));
    assert_eq!(child.state, AgentState::Working);
    assert!(agent(&collector, 1).is_some(), "its grandparent is still the row above it");
    collector.ingest(process_end(1, None)).unwrap();
    let child = agent(&collector, 3).expect("the grandchild still stays listed");
    assert_eq!(child.parent, None);
    assert_eq!(child.state, AgentState::Working);
}

#[test]
fn parent_and_child_on_one_process_end_cleanly_in_either_order() {
    for parent_first in [true, false] {
        let clock = Arc::new(FakeClock::new(NOW));
        let mut collector = Collector::new(clock.clone(), 17);
        for e in [
            plugin("session_start", 1, None), plugin("turn_start", 1, None),
            plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
        ] { collector.ingest(e).unwrap(); }
        let ends = if parent_first { vec![process_end(1, None), process_end(2, Some(1))] } else { vec![process_end(2, Some(1)), process_end(1, None)] };
        let mut outputs = Vec::new();
        for e in ends { outputs.extend(collector.ingest(e).unwrap()); }
        assert!(collector.snapshot().agents.is_empty(), "parent_first={parent_first}");
        assert!(outputs.iter().all(|o| !matches!(o, CollectorOutput::Moment(m) if m.kind == MomentKind::NeedsYou)), "a ring in between, parent_first={parent_first}");
        assert_eq!(sessions_count(&collector), 1, "the child was not a new session, parent_first={parent_first}");
    }
}

#[test]
fn an_end_for_a_parent_the_collector_does_not_have_leaves_the_child_alone() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    collector.ingest(plugin("session_end", 1, None)).unwrap();
    for e in [plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1))] { collector.ingest(e).unwrap(); }
    assert!(agent(&collector, 1).is_none(), "the ended parent is only a link, not a row");
    clock.advance(3000);
    collector.ingest(process_end(1, None)).unwrap();
    let child = agent(&collector, 2).expect("the child is not named by that end");
    assert_eq!(child.state, AgentState::Working);
    assert_eq!(child.parent, Some(hex(1)), "with no live row above it the old link is all there is");
}

#[test]
fn working_time_is_not_doubled_when_a_child_becomes_the_main_row() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None), plugin("turn_start", 1, None),
        plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
    ] { collector.ingest(e).unwrap(); }
    clock.advance(10_000);
    collector.ingest(process_end(1, None)).unwrap();
    clock.advance(10_000);
    collector.tick();
    assert_eq!(working_seconds(&collector), 20, "ten seconds before and ten after, each once");
    assert_eq!(union_working_seconds(&collector), 20, "the day union counts the same time once");
}

#[test]
fn the_later_end_of_the_childs_own_process_removes_it() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None), plugin("turn_start", 1, None),
        plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
    ] { collector.ingest(e).unwrap(); }
    collector.ingest(process_end(1, None)).unwrap();
    assert!(agent(&collector, 2).is_some());
    collector.ingest(process_end(2, Some(1))).unwrap();
    assert!(collector.snapshot().agents.is_empty());
}

#[test]
fn process_end_source_is_the_only_end_that_keeps_unnamed_children() {
    for source in ["plugin", "registry"] {
        let clock = Arc::new(FakeClock::new(NOW));
        let mut collector = Collector::new(clock.clone(), 17);
        for e in [
            plugin("session_start", 1, None), plugin("turn_start", 1, None),
            plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
        ] { collector.ingest(e).unwrap(); }
        collector.ingest(event("session_end", 1, None, source, None)).unwrap();
        assert!(collector.snapshot().agents.is_empty(), "{source} keeps the 0.1.13 tree behavior");
    }
}
