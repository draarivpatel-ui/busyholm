//! Issue 37: rare orders of Claude events that can hide or keep an alert.
mod common;
use common::*;

use std::sync::Arc;

use busyholm_contracts::snapshot::AgentState;
use collector::{Adapter, AdapterContext, Clock, Collector, CollectorOutput, FakeClock, IdentityHasher};
use collector_claude::fsx::Fsx;
use collector_claude::{ClaudeAdapter, ClaudeConfig};
use serde_json::{json, Value};

struct Run {
    scratch: Scratch,
    clock: Arc<FakeClock>,
    ctx: AdapterContext,
    adapter: ClaudeAdapter,
    collector: Collector,
    moments: Vec<String>,
}

impl Run {
    fn new() -> Run {
        let scratch = Scratch::new("issue-37");
        std::fs::create_dir_all(scratch.path().join("sessions")).unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
        let adapter = ClaudeAdapter::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
        let collector = Collector::new(clock.clone(), 17);
        let mut run = Run { scratch, clock, ctx, adapter, collector, moments: Vec::new() };
        run.registry(json!({"status":"busy"}));
        run.hook("UserPromptSubmit", json!({"prompt_id":"turn-a"}));
        run.clock.advance(3_000);
        run
    }
    fn take(&mut self, events: Vec<busyholm_contracts::AgentEvent>) {
        for event in events {
            for out in self.collector.ingest(event).unwrap() {
                if let CollectorOutput::Moment(m) = out {
                    self.moments.push(serde_json::to_value(&m).unwrap()["kind"].as_str().unwrap().to_string());
                }
            }
        }
    }
    fn hook(&mut self, name: &str, mut body: Value) -> AgentState {
        body["hook_event_name"] = name.into();
        body["session_id"] = "synthetic-session".into();
        let events = self.adapter.map_hook(body.to_string().as_bytes(), &self.ctx).unwrap();
        self.take(events);
        self.clock.advance(100);
        self.state()
    }
    fn tool(&mut self, name: &str, tool: &str, id: &str) -> AgentState {
        self.hook(name, json!({"tool_name":tool,"tool_use_id":id,"prompt_id":"turn-a"}))
    }
    fn asks(&mut self, tool: &str) -> AgentState {
        self.hook("PermissionRequest", json!({"tool_name":tool,"prompt_id":"turn-a"}))
    }
    fn registry(&mut self, status: Value) -> AgentState {
        let mut entry = json!({"pid":41001,"sessionId":"synthetic-session","startedAt":NOW,"procStart":"a","kind":"interactive","entrypoint":"cli","statusUpdatedAt":self.clock.now_ms()});
        entry.as_object_mut().unwrap().extend(status.as_object().unwrap().clone());
        std::fs::write(self.scratch.path().join("sessions/41001.json"), entry.to_string()).unwrap();
        self.poll()
    }
    fn poll(&mut self) -> AgentState {
        let events = self.adapter.poll(&self.ctx).unwrap();
        self.take(events);
        self.collector.tick();
        self.clock.advance(1_000);
        self.state()
    }
    fn state(&self) -> AgentState {
        self.collector.snapshot().agents.iter().find(|a| a.parent.is_none()).map(|a| a.state).unwrap_or(AgentState::Unknown)
    }
    fn waiting(&self) -> usize {
        self.collector.snapshot().attention.needs_you as usize
    }
}

/// Case 1. The first Stop was blocked (`stop_hook_active` false). The repeated copy of that same
/// blocked attempt is false too, while the real end of the continued turn is true.
#[test]
fn a_repeated_copy_of_a_blocked_stop_does_not_close_the_alert() {
    let mut run = Run::new();
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":false})), AgentState::YourTurn);
    run.tool("PreToolUse", "Bash", "tool-a");
    assert_eq!(run.asks("Bash"), AgentState::NeedsYou);
    assert_eq!(
        run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":false})),
        AgentState::NeedsYou,
        "a repeated copy of the blocked Stop closed the alert"
    );
    assert_eq!(
        run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":true})),
        AgentState::YourTurn,
        "the real end of the continued turn did not close the alert"
    );
}

/// The harmless order case 1 must not trade against: a background wake is a new prompt, so its
/// real end is false even though nothing blocked the first Stop.
#[test]
fn a_background_wake_with_a_new_prompt_id_still_ends() {
    let mut run = Run::new();
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":false})), AgentState::YourTurn);
    // The prompt hook can be missing. The first request of the wake already carries its new prompt id.
    run.hook("PreToolUse", json!({"tool_name":"Bash","tool_use_id":"tool-b","prompt_id":"turn-b"}));
    assert_eq!(run.hook("PermissionRequest", json!({"tool_name":"Bash","prompt_id":"turn-b"})), AgentState::NeedsYou);
    assert_eq!(
        run.hook("Stop", json!({"prompt_id":"turn-b","stop_hook_active":false})),
        AgentState::YourTurn,
        "the real end of a background wake was mistaken for a copy"
    );
}

/// Case 2 has no safe repair from the present payload. The same `permission_prompt` notification
/// bytes can be the finished main agent's network request or a copy of the helper's request. With
/// no agent id there is no fact to choose on, so Busyholm keeps the conservative meaning: it is the
/// helper's copy. This test pins the ambiguity instead of pretending it is solved.
#[test]
fn a_notification_without_an_agent_id_stays_with_the_waiting_helper() {
    let mut run = Run::new();
    run.hook("SubagentStart", json!({"agent_id":"child"}));
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":false})), AgentState::YourTurn);
    run.hook("PreToolUse", json!({"agent_id":"child","tool_name":"Bash","tool_use_id":"tool-a","prompt_id":"child-turn"}));
    run.hook("PermissionRequest", json!({"agent_id":"child","tool_name":"Bash","prompt_id":"child-turn"}));
    assert_eq!(run.waiting(), 1, "the helper waits");
    run.clock.advance(6_000);
    run.hook("Notification", json!({"notification_type":"permission_prompt"}));
    assert_eq!(run.waiting(), 1, "an unmarked notification opened a second, unowned alert");
}

/// Case 4 has the same kind of proof. When the start of turn-b is missed, `Stop(turn-b)` can be the
/// real end of turn-b, but exactly the same bytes can also be a late Stop of an old turn while
/// turn-a is still running. No monotonically increasing turn number is present, so accepting it
/// would sometimes hide a live alert. Busyholm therefore keeps the conservative rejection.
#[test]
fn a_stop_with_an_unknown_order_is_not_taken_as_the_real_end() {
    let mut run = Run::new();
    assert_eq!(run.state(), AgentState::Working);
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-b","stop_hook_active":false})), AgentState::Working);
}
