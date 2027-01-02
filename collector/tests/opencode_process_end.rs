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
fn plugin_in_session(kind: &str, id: u32, parent: Option<u32>, session: u32, request: Option<u32>) -> AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"opencode","instance":hex(id),"parent":parent.map(hex),"root_id":hex(9),
        "account_id":null,"session_id":hex(session),"turn_id":null,"request_id":request.map(hex),"host":"cli","kind":kind,
        "source":"plugin","confidence":"exact","t":NOW})).unwrap()
}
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
fn strip_draws(collector: &Collector, id: u32) -> bool {
    let snapshot = collector.snapshot();
    snapshot.agents.iter().find(|a| a.id == hex(id)).is_some_and(|a| {
        a.parent.as_ref().is_none_or(|parent| snapshot.agents.iter().any(|up| up.id == parent.as_str()))
    })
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
    collector.ingest(plugin("turn_start", 2, Some(1))).unwrap();
    let child = agent(&collector, 2).expect("the next sign of life keeps it listed");
    assert_eq!(child.parent, None, "it does not hook back to the ended parent");
    assert!(strip_draws(&collector, 2));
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
fn a_dead_middle_link_does_not_pull_a_grandchild_off_the_live_row_above() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None),
        plugin("session_start", 2, Some(1)),
        plugin("session_start", 3, Some(2)), plugin("turn_start", 3, Some(2)),
    ] { collector.ingest(e).unwrap(); }
    clock.advance(3000);
    collector.ingest(process_end(2, Some(1))).unwrap();
    assert_eq!(agent(&collector, 3).unwrap().parent, Some(hex(1)));
    collector.ingest(plugin("turn_start", 3, Some(2))).unwrap();
    let child = agent(&collector, 3).expect("the grandchild stays listed");
    assert_eq!(child.parent, Some(hex(1)), "it still belongs to the live grandparent");
    assert!(strip_draws(&collector, 3));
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
        clock.advance(300);
        let mut outputs = Vec::new();
        let mut snapshots = Vec::new();
        for e in ends {
            for output in collector.ingest(e).unwrap() {
                match output {
                    CollectorOutput::Snapshot(snapshot) => snapshots.push(snapshot),
                    other => outputs.push(other),
                }
            }
        }
        assert!(collector.snapshot().agents.is_empty(), "parent_first={parent_first}");
        if !parent_first {
            assert!(snapshots.iter().all(|snapshot| !snapshot.agents.iter().any(|a| a.id == hex(2) && a.parent.is_none())), "the helper flashed up as a main row");
        }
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
    assert_eq!(child.parent, None, "the ended parent cannot hide the child again");
    assert!(strip_draws(&collector, 2));
}


#[test]
fn events_after_the_parent_end_leave_the_child_drawn() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None), plugin("turn_start", 1, None),
        plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
    ] { collector.ingest(e).unwrap(); }
    clock.advance(3000);
    collector.ingest(process_end(1, None)).unwrap();
    for (kind, request) in [("turn_start", None), ("needs_answer", Some(77)), ("answered", Some(77)), ("turn_end", None)] {
        collector.ingest(event(kind, 2, Some(1), "plugin", request)).unwrap();
        let child = agent(&collector, 2).unwrap_or_else(|| panic!("{kind} removed the child"));
        assert_eq!(child.parent, None, "{kind} hooked it back to the dead parent");
        assert!(strip_draws(&collector, 2), "{kind} left it off the strip");
    }
    assert_eq!(agent(&collector, 2).unwrap().state, AgentState::YourTurn);
}

#[test]
fn a_parent_with_a_new_sign_of_life_takes_its_child_back() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for e in [
        plugin("session_start", 1, None),
        plugin("session_start", 2, Some(1)), plugin("turn_start", 2, Some(1)),
    ] { collector.ingest(e).unwrap(); }
    clock.advance(3000);
    collector.ingest(process_end(1, None)).unwrap();
    collector.ingest(plugin("turn_start", 2, Some(1))).unwrap();
    assert_eq!(agent(&collector, 2).unwrap().parent, None);
    collector.ingest(plugin("heartbeat", 1, None)).unwrap();
    assert!(agent(&collector, 1).is_some(), "the new sign of life brings the parent row back");
    collector.ingest(plugin("heartbeat", 2, Some(1))).unwrap();
    assert_eq!(agent(&collector, 2).unwrap().parent, Some(hex(1)));
    assert!(strip_draws(&collector, 2));
}

#[test]
fn a_child_first_seen_after_its_parent_ended_is_drawn_and_can_be_adopted_later() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    collector.ingest(plugin("session_start", 1, None)).unwrap();
    clock.advance(3000);
    collector.ingest(process_end(1, None)).unwrap();
    collector.ingest(plugin("session_start", 2, Some(1))).unwrap();
    let child = agent(&collector, 2).expect("a child first seen after the end is listed");
    assert_eq!(child.parent, None);
    assert!(strip_draws(&collector, 2));
    collector.ingest(plugin("session_start", 1, None)).unwrap();
    collector.ingest(plugin("heartbeat", 2, Some(1))).unwrap();
    assert_eq!(agent(&collector, 2).unwrap().parent, Some(hex(1)));
}


#[test]
fn a_restored_question_is_left_alone_when_the_parent_has_no_row() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut original = Collector::new(clock.clone(), 17);
    original.ingest(plugin_in_session("session_start", 1, None, 1, None)).unwrap();
    original.ingest(plugin_in_session("session_start", 2, Some(1), 1, None)).unwrap();
    original.ingest(plugin_in_session("needs_permission", 2, Some(1), 1, Some(77))).unwrap();
    let pending = original.pending_alerts();
    assert_eq!(pending.alerts.len(), 1);

    let mut collector = Collector::new(clock.clone(), 17);
    collector.restore_pending(pending).unwrap();
    assert_eq!(agent(&collector, 2).unwrap().state, AgentState::NeedsYou);
    assert!(agent(&collector, 1).is_none(), "the parent has no row after the restart");
    collector.ingest(process_end(1, None)).unwrap();
    let child = agent(&collector, 2).expect("the restored question is not named by the process end");
    assert_eq!(child.state, AgentState::NeedsYou);
    assert_eq!(child.parent, None);
    assert!(strip_draws(&collector, 2));
}

#[test]
fn an_event_naming_a_parent_the_collector_never_saw_keeps_that_link() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    collector.ingest(plugin("session_start", 2, Some(1))).unwrap();
    let child = agent(&collector, 2).expect("the child is listed");
    assert_eq!(child.parent, Some(hex(1)), "an unknown parent is not the same as an ended one");
    assert!(strip_draws(&collector, 2), "its placeholder row keeps it drawable");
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
