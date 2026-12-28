//! FIX-A finding H6 (red). A Codex child thread whose own hooks arrive BEFORE its rollout
//! `session_meta` is first created with `parent: None` and its own session scope. When the metadata
//! later names the parent, the collector must reconcile: the child becomes a subagent of the parent,
//! its finished turn counts as a subagent turn (not a main turn), and it is not a main session.
//!
//! A real `CodexAdapter` feeds a real `Collector`. Synthetic ids only; no files are touched.
use std::sync::Arc;
use collector::{Adapter, AdapterContext, Collector, FakeClock, IdentityHasher};
use collector::contracts::{common::Tool, ledger::Counts, snapshot::SnapshotAgent};
use collector::ledger::FixedCalendar;
use collector_codex::{CodexAdapter, RolloutStream};
use serde_json::{json, Value};

const NOW: u64 = 1_791_806_400_000;
const PARENT_RAW: &str = "H6-SYNTHETIC-PARENT-THREAD";
const CHILD_RAW: &str = "H6-SYNTHETIC-CHILD-THREAD";
const TURN_RAW: &str = "H6-SYNTHETIC-CHILD-TURN";
/// Longer than the collector's 5 s window in which a lower-ranked source cannot override a hook.
const SLOW_MS: u64 = 5_001;
/// Metadata arrives while the hook evidence is still fresh (a hook outranks a log line in that window).
const FAST_MS: u64 = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Order { HookFirst, LogFirst }

struct Outcome {
    parent_id: String,
    child: SnapshotAgent,
    parent_agent: SnapshotAgent,
    counts: Counts,
    /// turn_id of the child's `Stop` hook sent after the metadata was decoded.
    hook_turn: Option<String>,
    /// turn_id of the child's rollout `task_complete` decoded after the metadata.
    log_turn: Option<String>,
    expected_turn: String,
}

fn envelope(kind: &str, payload: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"timestamp": NOW, "type": kind, "payload": payload})).unwrap()
}
fn parent_meta() -> Vec<u8> { envelope("session_meta", json!({"id": PARENT_RAW, "source": "cli"})) }
fn child_meta() -> Vec<u8> {
    envelope("session_meta", json!({"id": CHILD_RAW,
        "source": {"subagent": {"thread_spawn": {"parent_thread_id": PARENT_RAW}}}}))
}

#[test]
fn a_resumed_helper_keeps_its_alert_after_the_old_parent_ends() {
    let mut rig = Rig::new();
    rig.log(0, &parent_meta());
    rig.log(1, &child_meta());
    let child = rig.ctx.instance(Tool::Codex, CHILD_RAW);
    let parent = rig.ctx.instance(Tool::Codex, PARENT_RAW);
    let start = |source: &str| serde_json::to_vec(&json!({
        "hook_event_name": "SessionStart", "session_id": CHILD_RAW, "source": source,
    })).unwrap();
    for source in ["startup", "compact"] {
        let events = rig.hook(&start(source));
        assert_eq!(events[0].parent.as_ref(), Some(&parent));
    }
    for _ in 0..2 {
        let events = rig.hook(&start("resume"));
        assert_eq!(events[0].parent, None);
        assert_eq!(events[0].session_id.as_ref(), Some(&child));
        assert!(serde_json::to_value(&events[0]).unwrap().get("detail").is_none());
    }
    let events = rig.log(1, &child_log("task_started"));
    assert_eq!(events[0].parent, None);
    rig.hook(&child_hook("PermissionRequest", true));
    let pending = rig.core.pending_alerts();
    let mut restarted = Collector::with_calendar(rig.clock.clone(), 1, Arc::new(FixedCalendar(0)));
    restarted.restore_resumed_sessions(rig.core.resumed_sessions().clone()).unwrap();
    restarted.restore_pending(pending).unwrap();
    let mut fresh = Rig::new();
    let mut rebuild = fresh.log(0, &parent_meta());
    rebuild.extend(fresh.log(1, &child_meta()));
    restarted.rebuild(rebuild).unwrap();
    let end = serde_json::to_vec(&json!({"hook_event_name":"SessionEnd","session_id":PARENT_RAW})).unwrap();
    let events = rig.hook(&end);
    for event in events { restarted.ingest(event).unwrap(); }
    for core in [&rig.core, &restarted] {
        let snapshot = core.snapshot();
        let waiting = snapshot.agents.iter().find(|agent| agent.id == child).expect("resumed child still present");
        assert_eq!(waiting.parent, None);
        assert_eq!(waiting.state, collector::contracts::snapshot::AgentState::NeedsYou);
    }
    assert_eq!(rig.core.ledger().days.values().next().unwrap()[&Tool::Codex].sessions, 2);
}

#[test]
fn an_explicit_resume_before_the_rollout_survives_a_restart_without_a_pending_alert() {
    let mut rig = Rig::new();
    rig.log(0, &parent_meta());
    let resume = serde_json::to_vec(&json!({
        "hook_event_name": "SessionStart", "session_id": CHILD_RAW, "source": "resume",
    })).unwrap();
    rig.hook(&resume);
    assert!(rig.core.pending_alerts().alerts.is_empty());

    let mut restarted = Collector::with_calendar(rig.clock.clone(), 1, Arc::new(FixedCalendar(0)));
    restarted.restore_resumed_sessions(rig.core.resumed_sessions().clone()).unwrap();
    let mut fresh = Rig::new();
    let mut events = fresh.log(0, &parent_meta());
    events.extend(fresh.log(1, &child_meta()));
    restarted.rebuild(events).unwrap();
    for event in fresh.hook(&child_hook("PermissionRequest", true)) {
        restarted.ingest(event).unwrap();
    }
    let end = serde_json::to_vec(&json!({"hook_event_name":"SessionEnd","session_id":PARENT_RAW})).unwrap();
    for event in fresh.hook(&end) {
        restarted.ingest(event).unwrap();
    }
    let child = rig.ctx.instance(Tool::Codex, CHILD_RAW);
    let snapshot = restarted.snapshot();
    let waiting = snapshot.agents.iter().find(|agent| agent.id == child).unwrap();
    assert_eq!(waiting.parent, None);
    assert_eq!(waiting.state, collector::contracts::snapshot::AgentState::NeedsYou);
    assert_eq!(rig.core.ledger().days.values().next().unwrap()[&Tool::Codex].sessions, 2);
}
fn child_log(kind: &str) -> Vec<u8> { envelope("event_msg", json!({"type": kind, "turn_id": TURN_RAW})) }

#[test]
fn a_nested_helper_keeps_its_direct_parent_and_its_rollout_answer_clears_the_alert() {
    let mut rig = Rig::new();
    let nested = "H6-SYNTHETIC-NESTED-THREAD";
    rig.streams.push(RolloutStream::default());
    rig.log(0, &parent_meta());
    rig.log(1, &child_meta());
    rig.log(2, &envelope("session_meta", json!({"id": nested,
        "source": {"subagent": {"thread_spawn": {"parent_thread_id": CHILD_RAW}}}})));
    rig.log(2, &child_log("task_started"));
    question_is_closed_by_its_answer(&mut rig, 2, PARENT_RAW, nested, CHILD_RAW);
}

#[test]
fn a_reattached_helpers_rollout_answer_clears_the_alert() {
    let mut rig = Rig::new();
    rig.log(0, &parent_meta());
    rig.log(1, &child_meta());
    let current = "H6-SYNTHETIC-NEW-PARENT";
    for (id, source) in [(current, "startup"), (CHILD_RAW, "resume")] {
        rig.hook(&serde_json::to_vec(&json!({
            "hook_event_name": "SessionStart", "session_id": id, "source": source,
        })).unwrap());
    }
    rig.log(1, &child_log("task_started"));
    question_is_closed_by_its_answer(&mut rig, 1, current, CHILD_RAW, current);
}

#[test]
fn a_saved_standalone_resume_accepts_an_explicit_parent_hook_after_restart() {
    let mut rig = Rig::new();
    let child = rig.ctx.instance(Tool::Codex, CHILD_RAW);
    let parent = rig.ctx.instance(Tool::Codex, PARENT_RAW);
    // The collector restores this record. The freshly constructed adapter only sees the old rollout.
    rig.core.restore_resumed_sessions(serde_json::from_value(json!([child])).unwrap()).unwrap();
    let mut history = rig.adapter.decode_record(&mut rig.streams[0], &parent_meta(), &rig.ctx).unwrap();
    history.extend(rig.adapter.decode_record(&mut rig.streams[1], &child_meta(), &rig.ctx).unwrap());
    rig.core.rebuild(history).unwrap();

    rig.hook(&child_hook("PermissionRequest", false));
    let current_parent = |rig: &Rig| rig.core.snapshot().agents.into_iter()
        .find(|agent| agent.id == child).unwrap().parent;
    assert_eq!(current_parent(&rig), None, "a hook without an agent ID is not proof");
    rig.hook(&serde_json::to_vec(&json!({
        "hook_event_name": "PermissionRequest", "session_id": PARENT_RAW, "agent_id": CHILD_RAW,
    })).unwrap());
    assert_eq!(current_parent(&rig), Some(parent));
}

fn question_is_closed_by_its_answer(rig: &mut Rig, file: usize, root: &str, helper: &str, parent: &str) {
    use collector::contracts::snapshot::AgentState;
    let id = rig.ctx.instance(Tool::Codex, helper);
    let parent = rig.ctx.instance(Tool::Codex, parent);
    let events = rig.hook(&serde_json::to_vec(&json!({
        "hook_event_name": "PreToolUse", "session_id": root, "agent_id": helper,
        "tool_name": "request_user_input", "tool_use_id": "ask1", "turn_id": TURN_RAW,
    })).unwrap());
    assert_eq!(events[0].parent.as_ref(), Some(&parent));
    let state = |rig: &Rig| rig.core.snapshot().agents.into_iter().find(|a| a.id == id).unwrap().state;
    assert_eq!(state(rig), AgentState::NeedsYou);
    rig.wait(SLOW_MS);
    rig.log(file, &envelope("response_item", json!({
        "type": "function_call", "name": "request_user_input", "call_id": "ask1", "arguments": "{}",
    })));
    let answer = rig.log(file, &envelope("response_item", json!({
        "type": "function_call_output", "call_id": "ask1", "output": "x",
    })));
    assert_eq!(answer[0].request_id, events[0].request_id);
    assert_ne!(state(rig), AgentState::NeedsYou);
}

#[test]
fn restored_questions_match_only_their_own_answer_in_both_id_formats() {
    use collector::{Clock, contracts::snapshot::AgentState};

    for legacy in [false, true] {
        for replay_answer in [false, true] {
            let mut rig = Rig::new();
            let child = rig.ctx.instance(Tool::Codex, CHILD_RAW);
            let scope = if legacy { rig.ctx.instance(Tool::Codex, PARENT_RAW) } else { child.clone() };
            let saved_id = rig.ctx.instance(Tool::Codex, &format!("request:{scope}:ask1"));
            let saved = json!({
                "schema_version": 1, "privacy": {"containsText": false}, "saved_at": NOW,
                "alerts": [{
                    "agent": child, "tool": "codex", "host": "cli",
                    "root_id": rig.adapter.root_id(&rig.ctx), "account_id": null,
                    "session_id": rig.ctx.instance(Tool::Codex, PARENT_RAW),
                    "request_id": saved_id, "reason": "question", "since": NOW,
                    "last_confirmed_at": NOW,
                }],
            });
            rig.core.restore_pending(serde_json::from_value(saved).unwrap()).unwrap();
            let mut history = rig.adapter.decode_record(&mut rig.streams[0], &parent_meta(), &rig.ctx).unwrap();
            history.extend(rig.adapter.decode_record(&mut rig.streams[1], &child_meta(), &rig.ctx).unwrap());
            rig.core.rebuild(history).unwrap();

            let waiting = |rig: &Rig| rig.core.snapshot().agents.into_iter()
                .any(|a| a.id == child && a.state == AgentState::NeedsYou);
            let output = |id: &str, timestamp| serde_json::to_vec(&json!({
                "timestamp": timestamp, "type": "response_item",
                "payload": {"type": "function_call_output", "call_id": id, "output": "x"},
            })).unwrap();
            rig.wait(SLOW_MS);
            rig.hook(&serde_json::to_vec(&json!({
                "hook_event_name": "PostToolUse", "session_id": PARENT_RAW, "agent_id": CHILD_RAW,
                "tool_name": "shell_command", "tool_use_id": "parallel",
            })).unwrap());
            assert!(waiting(&rig), "a parallel tool result must leave the alert open");
            let unrelated = output("another-question", rig.clock.now_ms());
            if replay_answer {
                let events = rig.adapter.decode_record(&mut rig.streams[1], &unrelated, &rig.ctx).unwrap();
                rig.core.rebuild(events).unwrap();
            } else {
                rig.log(1, &unrelated);
            }
            assert!(waiting(&rig), "another question's answer must leave the alert open");

            rig.wait(SLOW_MS);
            let answer = output("ask1", rig.clock.now_ms());
            if replay_answer {
                let events = rig.adapter.decode_record(&mut rig.streams[1], &answer, &rig.ctx).unwrap();
                rig.core.rebuild(events).unwrap();
            } else {
                rig.log(1, &answer);
            }
            assert!(!waiting(&rig), "legacy={legacy}, replay_answer={replay_answer}");
        }
    }
}

#[test]
fn a_resumed_helper_reattaches_to_the_parent_named_by_a_live_hook() {
    let mut rig = Rig::new();
    let current_parent = "NEW-SYNTHETIC-PARENT";
    let send = |value: Value| serde_json::to_vec(&value).unwrap();
    rig.log(0, &parent_meta());
    rig.log(1, &child_meta());
    rig.hook(&send(json!({"hook_event_name":"SessionStart","session_id":current_parent,"source":"startup"})));
    rig.hook(&send(json!({"hook_event_name":"SessionStart","session_id":CHILD_RAW,"source":"resume"})));
    let child = rig.ctx.instance(Tool::Codex, CHILD_RAW);
    let parent = rig.ctx.instance(Tool::Codex, current_parent);
    let request = send(json!({"hook_event_name":"PermissionRequest","session_id":current_parent,"agent_id":CHILD_RAW,"call_id":"rq"}));
    for _ in 0..2 {
        let events = rig.hook(&request);
        assert_eq!(events[0].parent.as_ref(), Some(&parent));
    }
    let events = rig.log(1, &child_log("task_started"));
    assert_eq!(events[0].parent.as_ref(), Some(&parent));
    let counts = &rig.core.ledger().days.values().next().unwrap()[&Tool::Codex];
    assert_eq!(counts.sessions, 3, "two main agents plus the standalone resume");

    let mut restarted = Collector::with_calendar(rig.clock.clone(), 1, Arc::new(FixedCalendar(0)));
    restarted.load_ledger(rig.core.ledger().clone()).unwrap();
    let memory = serde_json::to_vec(rig.core.resumed_sessions()).unwrap();
    restarted.restore_resumed_sessions(serde_json::from_slice(&memory).unwrap()).unwrap();
    restarted.restore_pending(rig.core.pending_alerts()).unwrap();
    let mut fresh = Rig::new();
    let mut events = fresh.log(0, &parent_meta());
    events.extend(fresh.log(1, &child_meta()));
    restarted.rebuild(events).unwrap();
    let old_end = send(json!({"hook_event_name":"SessionEnd","session_id":PARENT_RAW}));
    for e in fresh.hook(&old_end) { restarted.ingest(e).unwrap(); }
    let snapshot = restarted.snapshot();
    let waiting = snapshot.agents.iter().find(|agent| agent.id == child).unwrap();
    assert_eq!(waiting.parent.as_ref(), Some(&parent));
    assert_eq!(waiting.state, collector::contracts::snapshot::AgentState::NeedsYou);
    let current_end = send(json!({"hook_event_name":"SessionEnd","session_id":current_parent}));
    for e in fresh.hook(&current_end) { restarted.ingest(e).unwrap(); }
    assert!(restarted.snapshot().agents.iter().all(|agent| agent.id != child));
    assert_eq!(restarted.ledger().days.values().next().unwrap()[&Tool::Codex].sessions, 3);
}

#[test]
fn resuming_a_parent_placeholder_counts_the_new_main_session_once() {
    let mut rig = Rig::new();
    rig.log(0, &parent_meta());
    rig.hook(&serde_json::to_vec(&json!({
        "hook_event_name": "PermissionRequest", "session_id": CHILD_RAW, "agent_id": "grandchild",
    })).unwrap());
    rig.hook(&serde_json::to_vec(&json!({
        "hook_event_name": "PermissionRequest", "session_id": PARENT_RAW, "agent_id": CHILD_RAW,
    })).unwrap());
    rig.hook(&serde_json::to_vec(&json!({
        "hook_event_name": "SessionStart", "session_id": CHILD_RAW, "source": "resume",
    })).unwrap());
    assert_eq!(rig.core.ledger().days.values().next().unwrap()[&Tool::Codex].sessions, 2);
}

#[test]
fn repeated_starts_of_a_continuing_helper_keep_its_parent_and_session_count() {
    for hook_before_rollout in [false, true] {
        let mut rig = Rig::new();
        rig.log(0, &parent_meta());
        if !hook_before_rollout { rig.log(1, &child_meta()); }
        let start = serde_json::to_vec(&json!({
            "hook_event_name": "SessionStart", "session_id": CHILD_RAW, "source": "startup",
        })).unwrap();
        rig.hook(&start);
        rig.hook(&start);
        if hook_before_rollout {
            let events = rig.adapter.decode_record(&mut rig.streams[1], &child_meta(), &rig.ctx).unwrap();
            rig.core.rebuild(events).unwrap();
        }
        let child = rig.ctx.instance(Tool::Codex, CHILD_RAW);
        let parent = rig.ctx.instance(Tool::Codex, PARENT_RAW);
        let snapshot = rig.core.snapshot();
        let agent = snapshot.agents.iter().find(|agent| agent.id == child).unwrap();
        assert_eq!(agent.parent.as_ref(), Some(&parent), "hook_before_rollout={hook_before_rollout}");
        assert_eq!(rig.core.ledger().days.values().next().unwrap()[&Tool::Codex].sessions, 1);
    }
}
fn child_hook(kind: &str, with_turn: bool) -> Vec<u8> {
    let mut body = json!({"hook_event_name": kind, "session_id": CHILD_RAW});
    if with_turn { body["turn_id"] = json!(TURN_RAW); }
    serde_json::to_vec(&body).unwrap()
}

struct Rig {
    clock: Arc<FakeClock>,
    ctx: AdapterContext,
    core: Collector,
    adapter: CodexAdapter,
    streams: Vec<RolloutStream>,
}
impl Rig {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([61; 32]) };
        let core = Collector::with_calendar(clock.clone(), 1, Arc::new(FixedCalendar(0)));
        Self { clock, ctx, core, adapter: CodexAdapter::new(), streams: vec![RolloutStream::default(), RolloutStream::default()] }
    }
    /// Decode one rollout line of file `file` (0 = parent, 1 = child) and ingest every emitted event.
    fn log(&mut self, file: usize, line: &[u8]) -> Vec<collector::contracts::AgentEvent> {
        let events = self.adapter.decode_record(&mut self.streams[file], line, &self.ctx).unwrap();
        for event in events.clone() { self.core.ingest(event).expect("collector accepts a decoded log event"); }
        events
    }
    fn hook(&mut self, body: &[u8]) -> Vec<collector::contracts::AgentEvent> {
        let events = self.adapter.map_hook(body, &self.ctx).unwrap();
        for event in events.clone() { self.core.ingest(event).expect("collector accepts a hook event"); }
        events
    }
    fn wait(&self, ms: u64) { self.clock.advance(ms); }
}

/// The same child events in two orders. `gap` is the clock step between events.
fn run(order: Order, gap: u64) -> Outcome {
    let mut rig = Rig::new();
    rig.log(0, &parent_meta());
    rig.wait(SLOW_MS);
    match order {
        Order::HookFirst => {
            rig.hook(&child_hook("SessionStart", false)); rig.wait(gap);
            rig.hook(&child_hook("UserPromptSubmit", true)); rig.wait(gap);
            rig.log(1, &child_meta()); rig.wait(gap);
            rig.log(1, &child_log("task_started"));
        },
        Order::LogFirst => {
            rig.log(1, &child_meta()); rig.wait(gap);
            rig.hook(&child_hook("SessionStart", false)); rig.wait(gap);
            rig.hook(&child_hook("UserPromptSubmit", true)); rig.wait(gap);
            rig.log(1, &child_log("task_started"));
        },
    }
    rig.wait(SLOW_MS);
    // The metadata is known now: the hook and the rollout must scope the raw turn id the same way.
    let stop = rig.hook(&child_hook("Stop", true));
    rig.wait(SLOW_MS);
    let complete = rig.log(1, &child_log("task_complete"));
    rig.wait(SLOW_MS);

    let parent_id = rig.ctx.instance(Tool::Codex, PARENT_RAW);
    let child_id = rig.ctx.instance(Tool::Codex, CHILD_RAW);
    let snapshot = rig.core.snapshot();
    let find = |id: &str| snapshot.agents.iter().find(|a| a.id == id).cloned().unwrap_or_else(|| panic!("agent {id} missing from snapshot"));
    let counts = rig.core.ledger().days.values().next().expect("a day was counted")
        .get(&Tool::Codex).expect("codex counted").clone();
    Outcome {
        child: find(&child_id), parent_agent: find(&parent_id), parent_id: parent_id.clone(), counts,
        hook_turn: stop.first().and_then(|e| e.turn_id.clone()),
        log_turn: complete.first().and_then(|e| e.turn_id.clone()),
        expected_turn: rig.ctx.instance(Tool::Codex, &format!("turn:{child_id}:{TURN_RAW}")),
    }
}

fn check(order: Order, gap: u64) {
    let o = run(order, gap);
    let label = format!("{order:?} gap={gap}ms");
    // 1. The child is a subagent of the parent, in the parent's session scope.
    assert!(o.parent_agent.parent.is_none(), "{label}: the parent stays a main session");
    assert_eq!(o.child.parent.as_deref(), Some(o.parent_id.as_str()), "{label}: child parent in snapshot");
    assert_eq!(o.child.session_id.as_deref(), Some(o.parent_id.as_str()), "{label}: child session scope is the parent's");
    // 2. Ledger: one subagent turn, no main turn, and only the parent counted as a main session.
    assert_eq!(o.counts.subagent_turns, 1, "{label}: subagent_turns ({:?})", o.counts);
    assert_eq!(o.counts.turns, 0, "{label}: turns must not include the child ({:?})", o.counts);
    assert_eq!(o.counts.sessions, 1, "{label}: only the parent is a main session ({:?})", o.counts);
    // 3. After the metadata is known, hook and rollout turn ids for the same raw turn agree (parent scope).
    assert!(o.hook_turn.is_some(), "{label}: Stop hook carries a turn id");
    assert_eq!(o.hook_turn, o.log_turn, "{label}: hook and rollout turn ids agree");
    assert_eq!(o.hook_turn.as_deref(), Some(o.expected_turn.as_str()), "{label}: turn id is scoped by its own thread");
}

#[test] fn log_first_slow_child_is_a_subagent() { check(Order::LogFirst, SLOW_MS); }
#[test] fn log_first_fast_child_is_a_subagent() { check(Order::LogFirst, FAST_MS); }
#[test] fn hook_first_slow_child_is_reconciled_to_a_subagent() { check(Order::HookFirst, SLOW_MS); }
// Here the metadata arrives while the child's hook evidence is fresh (rank 4 hook vs rank 2 log, 5 s window);
// the reconciliation must not be dropped by that rank rule.
#[test] fn hook_first_fast_child_is_reconciled_to_a_subagent() { check(Order::HookFirst, FAST_MS); }

// Both orderings must leave the same codex day counts. working_seconds is compared only in the fast
// variant: with a slow gap the child legitimately ran as a main session for a few seconds before its
// metadata arrived, and the ledger cannot take those seconds back.
#[test]
fn both_orderings_leave_identical_codex_day_counts() {
    for gap in [FAST_MS, SLOW_MS] {
        let (mut hook_first, mut log_first) = (run(Order::HookFirst, gap).counts, run(Order::LogFirst, gap).counts);
        if gap == SLOW_MS { hook_first.working_seconds = 0; log_first.working_seconds = 0; }
        assert_eq!(hook_first, log_first, "codex day counts differ between orderings (gap {gap}ms)");
    }
}
