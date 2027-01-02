//! Codex runs tool calls in parallel and its `PermissionRequest` hook has no `tool_use_id`
//! (codex-rs/hooks/src/schema.rs), so the end of one call must not close the alert of another.
//! A hook inside a subagent carries the parent's `session_id` and the subagent's own `agent_id`.
//! A real `CodexAdapter` feeds a real `Collector`. Synthetic ids only.
use std::sync::Arc;
use collector::{Adapter, AdapterContext, Collector, FakeClock, IdentityHasher};
use collector::contracts::{common::Tool, snapshot::AgentState};
use collector_codex::{CodexAdapter, RolloutStream};
use serde_json::{json, Value};

const NOW: u64 = 1_791_806_400_000;

struct Run { clock: Arc<FakeClock>, ctx: AdapterContext, core: Collector, adapter: CodexAdapter, stream: RolloutStream }

impl Run {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
        let core = Collector::new(clock.clone(), 1);
        let mut run = Self { clock, ctx, core, adapter: CodexAdapter::new(), stream: RolloutStream::default() };
        run.log("session_meta", json!({"id": "main", "source": "cli"}));
        run.hook("UserPromptSubmit", json!({"turn_id": "turn-1"}));
        run.clock.advance(3_000); // a new session shows as starting for two seconds
        run
    }
    fn hook(&mut self, name: &str, mut body: Value) -> AgentState {
        body["hook_event_name"] = json!(name);
        body["session_id"] = json!("main");
        for event in self.adapter.map_hook(&serde_json::to_vec(&body).unwrap(), &self.ctx).unwrap() { self.core.ingest(event).unwrap(); }
        self.clock.advance(100);
        self.state("main")
    }
    fn log(&mut self, kind: &str, payload: Value) -> AgentState {
        let line = serde_json::to_vec(&json!({"timestamp": NOW, "type": kind, "payload": payload})).unwrap();
        for event in self.adapter.decode_record(&mut self.stream, &line, &self.ctx).unwrap() { self.core.ingest(event).unwrap(); }
        self.state("main")
    }
    fn tool(&mut self, name: &str, id: &str) -> AgentState { self.hook(name, json!({"tool_name": "Bash", "tool_use_id": id})) }
    fn asks(&mut self) -> AgentState { self.hook("PermissionRequest", json!({"tool_name": "Bash"})) }
    fn state(&self, thread: &str) -> AgentState {
        let id = self.ctx.instance(Tool::Codex, thread);
        self.core.snapshot().agents.iter().find(|a| a.id == id).expect("known thread").state
    }
}

#[test]
fn answering_one_of_two_permission_requests_keeps_the_agent_waiting() {
    let mut run = Run::new();
    run.tool("PreToolUse", "a");
    run.tool("PreToolUse", "b");
    run.asks();
    assert_eq!(run.asks(), AgentState::NeedsYou);
    run.clock.advance(20_000);
    assert_eq!(run.tool("PostToolUse", "a"), AgentState::NeedsYou, "the second command still waits");
    assert_eq!(run.tool("PostToolUse", "b"), AgentState::Working);
}

/// Hook delivery can put a call's end before its start. The late start is not a second open call,
/// so it must not keep a later permission open after that permission's own answer.
#[test]
fn a_start_hook_after_its_own_end_does_not_hold_a_later_permission() {
    let mut run = Run::new();
    run.tool("PostToolUse", "old");
    run.tool("PreToolUse", "old");
    run.tool("PreToolUse", "permission");
    assert_eq!(run.asks(), AgentState::NeedsYou);
    assert_eq!(run.tool("PostToolUse", "permission"), AgentState::Working);
}

/// A refused or failed call has no PostToolUse hook (codex-rs/core/src/tools/registry.rs).
#[test]
fn a_refused_call_does_not_hold_the_alert() {
    let mut run = Run::new();
    run.tool("PreToolUse", "a");
    run.tool("PreToolUse", "b");
    run.asks();
    run.asks();
    run.clock.advance(6_000);
    let done = json!({"type": "item_completed", "item": {"type": "CommandExecution", "id": "a", "status": "declined"}});
    assert_eq!(run.log("event_msg", done), AgentState::NeedsYou, "the second command still waits");
    assert_eq!(run.tool("PostToolUse", "b"), AgentState::Working);
    // An older rollout does not tell about the refusal; the next call that ends does.
    run.tool("PreToolUse", "c");
    assert_eq!(run.asks(), AgentState::NeedsYou);
    run.clock.advance(5_000);
    run.tool("PreToolUse", "d");
    assert_eq!(run.tool("PostToolUse", "d"), AgentState::Working);
}


/// A known decline is the end of that command even while the hook is still fresh. The turn must match:
/// without it the same kind of record can be a copy of older work.
#[test]
fn a_declined_command_ends_its_own_permission_inside_the_hook_window() {
    let mut run = Run::new();
    run.tool("PreToolUse", "declined");
    assert_eq!(run.hook("PermissionRequest", json!({"tool_name": "Bash", "turn_id": "turn-1"})), AgentState::NeedsYou);
    run.clock.advance(1_200);
    let done = json!({"type": "item_completed", "turn_id": "turn-1", "thread_id": "main",
        "item": {"type": "CommandExecution", "id": "declined", "command": ["pwd"], "status": "declined"}});
    assert_eq!(run.log("event_msg", done), AgentState::Working);
}


/// A rollout without the newer item shape still proves that the call ended once the hook priority
/// window is over. The output body is never read.
#[test]
fn an_ordinary_output_ends_the_permission_after_the_hook_window() {
    let mut run = Run::new();
    run.log("response_item", json!({"type": "function_call", "name": "exec_command", "call_id": "legacy"}));
    run.tool("PreToolUse", "legacy");
    assert_eq!(run.hook("PermissionRequest", json!({"tool_name": "Bash", "turn_id": "turn-1"})), AgentState::NeedsYou);
    run.clock.advance(6_000);
    assert_eq!(run.log("response_item", json!({"type": "function_call_output", "call_id": "legacy", "output": "rejected by user"})), AgentState::Working);
}


/// The same record of another turn is a copy or unrelated work, never the answer to this request.
#[test]
fn a_decline_of_another_turn_does_not_end_the_permission() {
    let mut run = Run::new();
    run.tool("PreToolUse", "declined");
    assert_eq!(run.hook("PermissionRequest", json!({"tool_name": "Bash", "turn_id": "turn-1"})), AgentState::NeedsYou);
    run.clock.advance(6_000);
    let done = json!({"type": "item_completed", "turn_id": "turn-other", "thread_id": "main",
        "item": {"type": "CommandExecution", "id": "declined", "command": ["pwd"], "status": "declined"}});
    assert_eq!(run.log("event_msg", done), AgentState::NeedsYou);
}

/// The decline of one parallel command must not hide another permission that can still be open.
#[test]
fn a_decline_leaves_the_bell_up_while_another_permission_of_the_turn_is_open() {
    let mut run = Run::new();
    run.tool("PreToolUse", "declined");
    run.tool("PreToolUse", "other");
    run.hook("PermissionRequest", json!({"tool_name": "Bash", "turn_id": "turn-1"}));
    assert_eq!(run.hook("PermissionRequest", json!({"tool_name": "Bash", "turn_id": "turn-1"})), AgentState::NeedsYou);
    run.clock.advance(1_200);
    let done = json!({"type": "item_completed", "turn_id": "turn-1", "thread_id": "main",
        "item": {"type": "CommandExecution", "id": "declined", "command": ["pwd"], "status": "declined"}});
    assert_eq!(run.log("event_msg", done), AgentState::NeedsYou);
}

#[test]
fn a_request_inside_a_subagent_is_the_subagents() {
    let mut run = Run::new();
    for agent in ["child-1", "child-2"] { run.hook("SubagentStart", json!({"agent_id": agent})); }
    run.clock.advance(3_000);
    for agent in ["child-1", "child-2"] {
        run.hook("PreToolUse", json!({"agent_id": agent, "tool_name": "Bash", "tool_use_id": agent}));
        run.hook("PermissionRequest", json!({"agent_id": agent, "tool_name": "Bash"}));
    }
    assert_eq!(run.core.snapshot().attention.needs_you, 2);
    assert_ne!(run.state("main"), AgentState::NeedsYou);
    run.hook("PostToolUse", json!({"agent_id": "child-1", "tool_name": "Bash", "tool_use_id": "child-1"}));
    assert_eq!((run.state("child-1"), run.state("child-2")), (AgentState::Working, AgentState::NeedsYou));
    // One that is stopped while it waits takes its alert with it.
    run.hook("SubagentStop", json!({"agent_id": "child-2"}));
    assert_eq!(run.core.snapshot().attention.needs_you, 0);
}

/// A waiting subagent must not be lost when its main session is quiet: the silence deadline removed the main
/// session and `remove` took every child with it, also one in needs_you (review finding 1).
#[test]
fn a_waiting_subagent_survives_a_quiet_main_session() {
    let mut run = Run::new();
    run.hook("SubagentStart", json!({"agent_id": "child-1"}));
    run.hook("PermissionRequest", json!({"agent_id": "child-1", "tool_name": "Bash"}));
    assert_eq!(run.state("child-1"), AgentState::NeedsYou);
    // The main session sends nothing while it waits for its subagent.
    for _ in 0..40 { run.clock.advance(60_000); run.core.tick(); }
    let snapshot = run.core.snapshot();
    assert_eq!(snapshot.attention.needs_you, 1, "the subagent's alert survives 40 minutes of silence");
    assert_eq!(snapshot.agents.len(), 2, "neither the main session nor its subagent is dropped");
    assert_eq!(run.state("child-1"), AgentState::NeedsYou);
}

/// A hook of a subagent is also activity of its main session, which sends nothing while the child works
/// (review finding 2: the main session showed "unknown" from about minute 20).
#[test]
fn a_working_subagent_keeps_its_main_session_working() {
    let mut run = Run::new();
    run.hook("SubagentStart", json!({"agent_id": "child-1"}));
    // The subagent works for 45 minutes; the main session sends nothing of its own.
    for _ in 0..45 {
        run.clock.advance(60_000);
        run.hook("PreToolUse", json!({"agent_id": "child-1", "tool_name": "Bash", "tool_use_id": "call-1"}));
    }
    let id = run.ctx.instance(Tool::Codex, "main");
    let main = run.core.snapshot().agents.iter().find(|a| a.id == id).map(|a| a.state);
    assert_eq!(main, Some(AgentState::Working), "the child's hooks count as the main session's activity");
}

/// Another program's Stop hook blocked the stop, Codex went on and asked, and the person pressed Esc. The end has the
/// same turn id as the blocked stop and still counts.
#[test]
fn an_interrupt_after_a_blocked_stop_ends_the_alert() {
    let mut run = Run::new();
    run.hook("Stop", json!({"turn_id": "turn-1"}));
    run.hook("PreToolUse", json!({"turn_id": "turn-1", "tool_name": "Bash", "tool_use_id": "a"}));
    assert_eq!(run.hook("PermissionRequest", json!({"turn_id": "turn-1", "tool_name": "Bash"})), AgentState::NeedsYou);
    assert_eq!(run.hook("Interrupt", json!({"turn_id": "turn-1"})), AgentState::YourTurn);
}

// Codex 0.180.0, hooks/src/schema.rs and core/src/tools/registry.rs. The synchronous
// function keeps its old hook name even in the message_user namespace.
fn question_hook(post: bool) -> Value {
    let mut hook = json!({
        "turn_id": "turn-1", "transcript_path": null, "cwd": "/invented",
        "model": "example", "permission_mode": "default", "tool_name": "request_user_input",
        "tool_use_id": "call_question", "tool_input": {"questions": [{
            "id": "theme", "header": "Theme", "question": "Which theme?",
            "options": [{"label": "Blue", "description": "Cool"}, {"label": "Red", "description": "Warm"}]
        }]}
    });
    if post { hook["tool_response"] = json!(r#"{"answers":{"theme":{"answers":["Blue"]}}}"#); }
    hook
}

#[test]
fn synchronous_question_waits_for_its_own_answer() {
    let mut run = Run::new();
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::NeedsYou);
    let snapshot = run.core.snapshot();
    assert_eq!(snapshot.agents[0].reason, Some(collector::contracts::common::NeedsYouReason::Question));
    assert!(snapshot.agents[0].request_id.is_some());
    assert_eq!(run.tool("PostToolUse", "other"), AgentState::NeedsYou);
    assert_eq!(run.hook("PostToolUse", question_hook(true)), AgentState::Working);
    assert!(!run.adapter.waiting());
}

#[test]
fn synchronous_question_is_removed_when_codex_disappears() {
    let mut run = Run::new();
    run.hook("PreToolUse", question_hook(false));
    for event in run.adapter.all_gone(&run.ctx) { run.core.ingest(event).unwrap(); }
    assert!(run.core.snapshot().agents.is_empty());
    assert!(!run.adapter.waiting());
}

#[test]
fn later_parallel_work_cannot_dismiss_a_question_and_a_stop_can() {
    let mut run = Run::new();
    run.hook("PreToolUse", question_hook(false));
    run.clock.advance(5_000);
    run.tool("PreToolUse", "other");
    assert_eq!(run.tool("PostToolUse", "other"), AgentState::NeedsYou);
    assert!(run.adapter.waiting());
    assert_eq!(run.hook("Interrupt", json!({"turn_id": "turn-1"})), AgentState::YourTurn);
    assert!(!run.adapter.waiting());
}

/// A request_user_input call that fails before PostToolUse (invalid arguments, a hook veto, a root-only
/// rejection, cancellation) records a function_call_output in the rollout but no PostToolUse hook
/// (codex-rs/core/src/tools/registry.rs returns no post payload for an unsuccessful result). The durable
/// output for the exact call id must close the pending question (review Q1).
#[test]
fn a_failed_question_call_closes_the_question_when_the_rollout_records_its_output() {
    let mut run = Run::new();
    // The question is asked with empty options, which the handler rejects before prompting.
    let mut hook = question_hook(false);
    hook["tool_input"] = json!({"questions": [{"id": "theme", "header": "Theme", "question": "Which theme?", "options": []}]});
    assert_eq!(run.hook("PreToolUse", hook), AgentState::NeedsYou);
    assert!(run.adapter.waiting());
    // The rollout records the call and its failed output. Only type, name and call id are read, never the body.
    run.log("response_item", json!({"type": "function_call", "name": "request_user_input", "call_id": "call_question"}));
    let output = json!({"type": "function_call_output", "call_id": "call_question",
        "output": "request_user_input requires non-empty options for every question"});
    assert_eq!(run.log("response_item", output), AgentState::Working);
    assert!(!run.adapter.waiting());
}

/// A function_call_output for a different call id must not close the pending question (review Q1:
/// exact id matching is kept so unrelated parallel results cannot clear the question).
#[test]
fn a_function_call_output_for_another_call_id_keeps_the_question_open() {
    let mut run = Run::new();
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::NeedsYou);
    // An output for a call the rollout did not name request_user_input emits nothing.
    run.log("response_item", json!({"type": "function_call", "name": "Bash", "call_id": "call_other"}));
    let output = json!({"type": "function_call_output", "call_id": "call_other", "output": "done"});
    assert_eq!(run.log("response_item", output), AgentState::NeedsYou);
    assert!(run.adapter.waiting());
    // The matching output still closes it.
    run.log("response_item", json!({"type": "function_call", "name": "request_user_input", "call_id": "call_question"}));
    let output = json!({"type": "function_call_output", "call_id": "call_question", "output": "answered"});
    assert_eq!(run.log("response_item", output), AgentState::Working);
    assert!(!run.adapter.waiting());
}

/// The failed function_call_output can arrive BEFORE the opening PreToolUse hook (hooks are asynchronous,
/// installer/src/lib.rs). The later hook must not raise a question nobody can close (review: the output
/// was processed and forgotten, then the hook opened a false NeedsYou).
#[test]
fn a_failed_output_before_the_opening_hook_leaves_no_false_question() {
    let mut run = Run::new();
    // The rollout records the call and its failed output first.
    run.log("response_item", json!({"type": "function_call", "name": "request_user_input", "call_id": "call_question"}));
    let output = json!({"type": "function_call_output", "call_id": "call_question",
        "output": "request_user_input requires non-empty options for every question"});
    run.log("response_item", output);
    // The opening hook arrives late. It must be dropped, not raise a false NeedsYou.
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::Working,
        "the late opening hook raised a false question");
    assert!(!run.adapter.waiting(), "the adapter still waits for an answer nobody will give");
}

#[test]
fn async_messages_do_not_block_and_a_permission_can_outlast_a_question() {
    let mut run = Run::new();
    for name in ["request_user_input_async", "send_message_to_user_async", "mcp__demo__request_user_input"] {
        assert_eq!(run.hook("PreToolUse", json!({"tool_name":name,"tool_use_id":name})), AgentState::Working);
    }
    run.tool("PreToolUse", "parallel");
    run.asks();
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::NeedsYou);
    assert_eq!(run.hook("PostToolUse", question_hook(true)), AgentState::NeedsYou);
    assert_eq!(run.tool("PostToolUse", "parallel"), AgentState::Working);
}

/// The rollout stream can begin after the function_call record (a tail window starts at the last
/// 65,536 bytes, collector-codex/src/tail.rs). The output of an OPEN question must still close it
/// with the same call id, because the id is the correlation id and no function name is needed.
#[test]
fn output_of_open_question_closes_it_even_when_stream_missed_call() {
    let mut run = Run::new();
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::NeedsYou);
    assert!(run.adapter.waiting());
    // Only the output is read; the stream never saw the function_call record for this call id.
    let output = json!({"type": "function_call_output", "call_id": "call_question",
        "output": "request_user_input requires non-empty options for every question"});
    assert_eq!(run.log("response_item", output), AgentState::Working,
        "the output of an open question was ignored because the stream missed its function_call record");
    assert!(!run.adapter.waiting());
}

/// The same hole when the output is read BEFORE the late opening hook: neither Waits nor the collector
/// may learn the id too late, or the hook opens an unclosable question.
#[test]
fn output_before_late_hook_closes_it_even_when_stream_missed_call() {
    let mut run = Run::new();
    // The stream began after the function_call record; the output arrives before the opening hook.
    let output = json!({"type": "function_call_output", "call_id": "call_question",
        "output": "request_user_input requires non-empty options for every question"});
    run.log("response_item", output);
    // The late opening hook for the same call id must be dropped, not raise a false question.
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::Working,
        "the late opening hook raised a false question");
    assert!(!run.adapter.waiting(), "the adapter still waits for an answer nobody will give");
}

/// An ordinary tool output whose call the stream SAW must stay silent: it fills no answered-id
/// memory and changes no state, even while a question is open.
#[test]
fn output_of_seen_ordinary_call_stays_silent_while_a_question_is_open() {
    let mut run = Run::new();
    assert_eq!(run.hook("PreToolUse", question_hook(false)), AgentState::NeedsYou);
    // The stream saw this ordinary call's function_call record.
    run.log("response_item", json!({"type": "function_call", "name": "Bash", "call_id": "call_other"}));
    let output = json!({"type": "function_call_output", "call_id": "call_other", "output": "done"});
    assert_eq!(run.log("response_item", output), AgentState::NeedsYou,
        "an ordinary tool output whose call was seen changed the open question");
    assert!(run.adapter.waiting());
    // A seen question call's output still closes the question.
    run.log("response_item", json!({"type": "function_call", "name": "request_user_input", "call_id": "call_question"}));
    let output = json!({"type": "function_call_output", "call_id": "call_question", "output": "answered"});
    assert_eq!(run.log("response_item", output), AgentState::Working);
}

#[test]
fn a_late_start_of_the_same_turn_does_not_answer_a_permission_request() {
    let mut run = Run::new();
    let ask = json!({"tool_name":"Bash","turn_id":"turn-1"});
    assert_eq!(run.hook("PermissionRequest", ask), AgentState::NeedsYou);
    run.clock.advance(5_001);
    let start = json!({"type":"task_started","turn_id":"turn-1","started_at":NOW / 1000});
    assert_eq!(run.log("event_msg", start), AgentState::NeedsYou);
    assert_eq!(run.tool("PostToolUse", "a"), AgentState::Working);
}

/// A helper has no prompt hook, so only the rollout says that its turn runs.
#[test]
fn a_helper_that_is_quiet_after_the_answer_still_works() {
    let mut run = Run::new();
    let mut child = RolloutStream::default();
    std::mem::swap(&mut run.stream, &mut child);
    run.log("session_meta", json!({"id": "child-1", "source": {"subagent": {"thread_spawn": {"parent_thread_id": "main"}}}}));
    run.hook("SubagentStart", json!({"agent_id": "child-1", "turn_id": "turn-c"}));
    run.clock.advance(3_000); // a new helper shows as starting for two seconds
    let call = json!({"agent_id": "child-1", "turn_id": "turn-c", "tool_name": "Bash", "tool_use_id": "a"});
    run.hook("PreToolUse", call.clone());
    run.hook("PermissionRequest", json!({"agent_id": "child-1", "turn_id": "turn-c", "tool_name": "Bash"}));
    run.log("event_msg", json!({"type": "task_started", "turn_id": "turn-c", "started_at": NOW / 1000}));
    assert_eq!(run.state("child-1"), AgentState::NeedsYou);
    run.hook("PostToolUse", call);
    assert_eq!(run.state("child-1"), AgentState::Working);
    run.clock.advance(100_000);
    run.core.tick();
    assert_eq!(run.state("child-1"), AgentState::Working, "a helper that thinks looks finished");
}

/// Codex runs no hook when it stops the turn of a helper. Its rollout can say so seconds after the last hook.
#[test]
fn a_helper_stopped_right_after_the_answer_does_not_look_busy() {
    let mut run = Run::new();
    let mut child = RolloutStream::default();
    std::mem::swap(&mut run.stream, &mut child);
    run.log("session_meta", json!({"id": "child-1", "source": {"subagent": {"thread_spawn": {"parent_thread_id": "main"}}}}));
    run.hook("SubagentStart", json!({"agent_id": "child-1", "turn_id": "turn-c"}));
    run.clock.advance(3_000);
    let call = json!({"agent_id": "child-1", "turn_id": "turn-c", "tool_name": "Bash", "tool_use_id": "a"});
    run.hook("PreToolUse", call.clone());
    run.hook("PermissionRequest", json!({"agent_id": "child-1", "turn_id": "turn-c", "tool_name": "Bash"}));
    run.hook("PostToolUse", call);
    assert_eq!(run.state("child-1"), AgentState::Working);
    run.log("event_msg", json!({"type": "turn_aborted", "turn_id": "turn-other", "reason": "interrupted"}));
    assert_eq!(run.state("child-1"), AgentState::Working, "the stop of another turn counted");
    run.log("event_msg", json!({"type": "turn_aborted", "turn_id": "turn-c", "reason": "interrupted"}));
    assert_eq!(run.state("child-1"), AgentState::YourTurn);
}

/// Codex runs its hooks in the background, so the last hook of a stopped turn can come late. After a restart
/// nothing tells it from the answer to the open request. The end of the turn that runs must still count, also
/// when the start of that turn is too far back in the rollout to be read again.
#[test]
fn a_late_result_of_an_older_turn_does_not_hide_the_end_of_this_one() {
    for start_is_read in [true, false] {
        for stopped in [false, true] {
            let mut run = Run::new();
            let old = json!({"turn_id": "turn-1", "tool_name": "Bash", "tool_use_id": "a"});
            run.hook("PreToolUse", old.clone());
            run.log("event_msg", json!({"type": "turn_aborted", "turn_id": "turn-1", "reason": "interrupted"}));
            run.hook("UserPromptSubmit", json!({"turn_id": "turn-2"}));
            assert_eq!(run.hook("PermissionRequest", json!({"turn_id": "turn-2", "tool_name": "Bash"})), AgentState::NeedsYou);

            let mut core = Collector::new(run.clock.clone(), 1);
            core.restore_pending(run.core.pending_alerts()).unwrap();
            run.adapter = CodexAdapter::new();
            run.stream = RolloutStream::default();
            let mut lines = vec![("session_meta", json!({"id": "main", "source": "cli"}))];
            if start_is_read {
                lines.push(("event_msg", json!({"type": "task_started", "turn_id": "turn-2", "started_at": NOW / 1000})));
            }
            let mut history = Vec::new();
            for (kind, payload) in lines {
                let line = serde_json::to_vec(&json!({"timestamp": NOW, "type": kind, "payload": payload})).unwrap();
                history.extend(run.adapter.decode_record(&mut run.stream, &line, &run.ctx).unwrap());
            }
            core.rebuild(history).unwrap();
            run.core = core;
            assert_eq!(run.state("main"), AgentState::NeedsYou);

            run.hook("PostToolUse", old);
            // That hook is the newest evidence and names another turn, so it wins over the rollout for five seconds.
            if stopped { run.clock.advance(5_000); }
            let end = if stopped {
                run.log("event_msg", json!({"type": "turn_aborted", "turn_id": "turn-2", "reason": "interrupted"}))
            } else {
                run.hook("Stop", json!({"turn_id": "turn-2"}))
            };
            assert_eq!(end, AgentState::YourTurn, "start read: {start_is_read}, stopped: {stopped}");
        }
    }
}

/// The end of one turn and the start of the next can both be missed. The id that is known is then the old one, and
/// the end of the turn that runs does not match it. The answer must not keep that turn open for ever.
#[test]
fn an_answer_does_not_open_a_turn_whose_start_was_missed() {
    let mut run = Run::new();
    run.clock.advance(21 * 60_000);
    run.core.tick();
    assert_eq!(run.state("main"), AgentState::Unknown);
    let call = json!({"turn_id": "turn-2", "tool_name": "Bash", "tool_use_id": "b"});
    assert_eq!(run.hook("PermissionRequest", json!({"turn_id": "turn-2", "tool_name": "Bash"})), AgentState::NeedsYou);
    assert_eq!(run.hook("PostToolUse", call), AgentState::Working);
    run.hook("Stop", json!({"turn_id": "turn-2"}));
    run.clock.advance(100_000);
    run.core.tick();
    assert_eq!(run.state("main"), AgentState::YourTurn, "a finished agent still looks busy");
}

/// A helper can be stopped, go on with a new turn and ask, all before its rollout is read again. The hooks of the new
/// turn come first then, and the end of the old turn must not hide the new request. Nor after a late hook of the old one.
#[test]
fn the_late_stop_of_one_turn_does_not_hide_a_request_of_the_next() {
    for late_hook in [false, true] {
        let mut run = Run::new();
        let mut child = RolloutStream::default();
        std::mem::swap(&mut run.stream, &mut child);
        run.log("session_meta", json!({"id": "child-1", "source": {"subagent": {"thread_spawn": {"parent_thread_id": "main"}}}}));
        run.log("event_msg", json!({"type": "task_started", "turn_id": "turn-c", "started_at": NOW / 1000}));
        run.clock.advance(3_000);
        run.core.tick();
        let call = |turn: &str, id: &str| json!({"agent_id": "child-1", "turn_id": turn, "tool_name": "Bash", "tool_use_id": id});
        run.hook("PreToolUse", call("turn-c", "a"));
        run.hook("PreToolUse", call("turn-d", "b"));
        run.hook("PermissionRequest", json!({"agent_id": "child-1", "turn_id": "turn-d", "tool_name": "Bash"}));
        assert_eq!(run.state("child-1"), AgentState::NeedsYou);
        if late_hook { run.hook("PostToolUse", call("turn-c", "a")); }
        run.log("event_msg", json!({"type": "turn_aborted", "turn_id": "turn-c", "reason": "interrupted"}));
        assert_eq!(run.state("child-1"), AgentState::NeedsYou, "the end of the old turn hid the request, late hook: {late_hook}");
        run.log("event_msg", json!({"type": "task_started", "turn_id": "turn-d", "started_at": NOW / 1000}));
        run.clock.advance(100_000);
        run.core.tick();
        assert_eq!(run.state("child-1"), AgentState::NeedsYou, "the start of the new turn hid the request, late hook: {late_hook}");
    }
}
