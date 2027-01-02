//! What a restart reads again from a Codex log: a usage limit that still holds, and lines from before and after the
//! clock was set back. Real log lines go through a real `CodexAdapter` into `Collector::rebuild`. Synthetic ids only.
use std::sync::Arc;
use collector::{AdapterContext, Collector, FakeClock, IdentityHasher};
use collector::contracts::{common::Tool, snapshot::AgentState};
use collector_codex::{CodexAdapter, RolloutStream};
use serde_json::{json, Value};

const NOW: u64 = 1_791_806_400_000;
const MINUTE: u64 = 60_000;

/// Feeds the lines (time, type, payload) to a collector that starts at `wall`.
fn restart(wall: u64, lines: &[(u64, &str, Value)]) -> (Collector, AgentState) {
    let clock = Arc::new(FakeClock::new(wall));
    let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
    let (mut adapter, mut stream, mut history) = (CodexAdapter::new(), RolloutStream::default(), Vec::new());
    for (at, kind, payload) in lines {
        let line = serde_json::to_vec(&json!({"timestamp": at, "type": kind, "payload": payload})).unwrap();
        history.extend(adapter.decode_record(&mut stream, &line, &ctx).unwrap());
    }
    let mut core = Collector::new(clock, 1);
    core.rebuild(history).unwrap();
    let id = ctx.instance(Tool::Codex, "main");
    let state = core.snapshot().agents.iter().find(|a| a.id == id).expect("known thread").state;
    (core, state)
}

fn session(at: u64) -> (u64, &'static str, Value) { (at, "session_meta", json!({"id": "main", "source": "cli", "timestamp": at})) }
fn started(at: u64, turn: &str) -> (u64, &'static str, Value) {
    (at, "event_msg", json!({"type": "task_started", "turn_id": turn, "started_at": at / 1000}))
}
fn limit(at: u64, turn: &str, reset: u64) -> [(u64, &'static str, Value); 2] {
    [(at, "event_msg", json!({"type": "token_count", "info": {"total_token_usage": {"total_tokens": 1000}},
        "rate_limits": {"primary": {"used_percent": 100, "window_minutes": 300, "resets_at": reset / 1000}, "secondary": null, "rate_limit_reached_type": null}})),
     (at, "event_msg", json!({"type": "task_complete", "turn_id": turn, "error": {"codex_error_info": "usage_limit_exceeded"}}))]
}

#[test]
fn a_limit_survives_a_restart_until_its_reset() {
    let reset = NOW + 120 * MINUTE;
    let mut lines = vec![session(NOW), started(NOW + 1_000, "one")];
    lines.extend(limit(NOW + 2_000, "one", reset));
    assert_eq!(restart(NOW + 90 * MINUTE, &lines).1, AgentState::Limited, "an hour and a half later");
    assert_ne!(restart(NOW + 121 * MINUTE, &lines).1, AgentState::Limited, "after the reset");

    // A new prompt while the limit holds is only an attempt.
    lines.push(started(NOW + 5 * MINUTE, "two"));
    assert_eq!(restart(NOW + 90 * MINUTE, &lines).1, AgentState::Limited, "after another prompt");

    // A turn that ends normally is proof that the limit is over.
    lines.push((NOW + 6 * MINUTE, "event_msg", json!({"type": "task_complete", "turn_id": "two"})));
    assert_ne!(restart(NOW + 90 * MINUTE, &lines).1, AgentState::Limited, "after a finished turn");
}


#[test]
fn a_restored_permission_is_not_cleared_by_another_calls_output_after_rebuild() {
    let wall = NOW + 3_000;
    let clock = Arc::new(FakeClock::new(wall));
    let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
    let mut adapter = CodexAdapter::new();
    let agent = ctx.instance(Tool::Codex, "main");
    let saved = json!({
        "schema_version": 1, "privacy": {"containsText": false}, "saved_at": NOW,
        "alerts": [{
            "agent": agent, "tool": "codex", "host": "cli",
            "root_id": adapter.root_id(&ctx), "account_id": null,
            "session_id": ctx.instance(Tool::Codex, "main"),
            "request_id": null, "reason": "permission", "since": NOW,
            "last_confirmed_at": NOW,
        }],
    });
    let mut core = Collector::new(clock, 1);
    core.restore_pending(serde_json::from_value(saved).unwrap()).unwrap();

    let lines = [
        session(NOW),
        (NOW + 1_000, "response_item", json!({"type": "function_call", "name": "exec_command", "call_id": "other"})),
        (NOW + 2_000, "response_item", json!({"type": "function_call_output", "call_id": "other", "output": "done"})),
    ];
    let mut stream = RolloutStream::default();
    let mut history = Vec::new();
    for (at, kind, payload) in lines {
        let line = serde_json::to_vec(&json!({"timestamp": at, "type": kind, "payload": payload})).unwrap();
        history.extend(adapter.decode_record(&mut stream, &line, &ctx).unwrap());
    }
    core.rebuild(history).unwrap();
    let id = ctx.instance(Tool::Codex, "main");
    let state = core.snapshot().agents.iter().find(|a| a.id == id).expect("known thread").state;
    assert_eq!(state, AgentState::NeedsYou, "a copied output cannot answer a permission this run never saw open");
}

#[test]
fn copied_outputs_in_a_fork_do_not_make_a_restarted_chat_working() {
    let lines = [
        session(NOW),
        (NOW + 500, "session_meta", json!({"id": "parent", "source": "cli", "timestamp": NOW})),
        (NOW + 1_000, "response_item", json!({"type": "function_call", "name": "exec_command", "call_id": "copied"})),
        (NOW + 2_000, "response_item", json!({"type": "function_call_output", "call_id": "copied", "output": "done"})),
    ];
    assert_ne!(restart(NOW + 3_000, &lines).1, AgentState::Working, "the fork did not run that command in this Busyholm run");
}

#[test]
fn a_clock_set_back_does_not_reorder_the_log() {
    let back = NOW - 5 * MINUTE;
    let lines = [
        session(NOW),
        started(NOW + 1_000, "one"),
        (NOW + 2_000, "event_msg", json!({"type": "task_complete", "turn_id": "one"})),
        started(back, "two"),
    ];
    assert_eq!(restart(back + 1_000, &lines).1, AgentState::Working, "the second turn runs");
}

/// One line from a moment when the clock was years ahead says nothing about the lines after it.
#[test]
fn a_line_from_the_future_does_not_reorder_the_log() {
    let mut lines = vec![session(NOW), started(NOW + 1_000, "one")];
    lines.push((NOW + 900 * 24 * 60 * MINUTE, "event_msg", json!({"type": "task_complete", "turn_id": "one"})));
    lines.push(started(NOW + 3_000, "two"));
    assert_eq!(restart(NOW + 4_000, &lines).1, AgentState::Working, "the turn after it runs");
    lines.push((NOW + 5_000, "event_msg", json!({"type": "task_complete", "turn_id": "two"})));
    assert_eq!(restart(NOW + 6_000, &lines).1, AgentState::YourTurn, "the turn after it is over");
}
