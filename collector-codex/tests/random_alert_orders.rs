//! A Codex turn, observed through the actual hook and rollout decoders. The agent
//! knows which calls are waiting. Busyholm gets only a tool name for permissions,
//! so two simultaneous Bash prompts share one visible alert until both are done.
//! A restart gets saved alerts, relationship overrides and the rollout, never a
//! replay of past hooks. The saved alert format represents one request per agent.
use std::sync::Arc;
use collector::{Adapter, AdapterContext, Clock, Collector, CollectorOutput, FakeClock, IdentityHasher};
use collector::contracts::{common::Tool, moment::MomentKind, snapshot::AgentState, AgentEvent};
use collector_codex::{CodexAdapter, RolloutStream};
use serde_json::{json, Value};

const NOW: u64 = 1_791_806_400_000;

struct Run {
    clock: Arc<FakeClock>,
    ctx: AdapterContext,
    core: Collector,
    adapter: CodexAdapter,
    stream: RolloutStream,
    lines: Vec<Vec<u8>>,
    trace: Vec<String>,
    bells: Vec<MomentKind>,
}

impl Run {
    fn new(seed: u64, case: u64) -> Self {
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext {
            clock: clock.clone(),
            identities: IdentityHasher::new(collector::private_io::random().unwrap()),
        };
        Self {
            core: Collector::new(clock.clone(), 1), clock, ctx, adapter: CodexAdapter::new(),
            stream: RolloutStream::default(), lines: Vec::new(), bells: Vec::new(),
            trace: vec![format!("seed {seed} case {case}")],
        }
    }

    fn observe(&mut self, outputs: Vec<CollectorOutput>) {
        for out in outputs {
            if let CollectorOutput::Moment(m) = out {
                if matches!(m.kind, MomentKind::NeedsYou | MomentKind::TurnEnd | MomentKind::Error) {
                    self.bells.push(m.kind);
                }
            }
        }
    }

    fn send(&mut self, events: Vec<AgentEvent>) {
        for event in events {
            let outputs = self.core.ingest(event).unwrap();
            self.observe(outputs);
        }
    }

    fn hook(&mut self, name: &str, mut body: Value) {
        body["hook_event_name"] = json!(name);
        self.trace.push(body.to_string());
        let events = self.adapter.map_hook(&serde_json::to_vec(&body).unwrap(), &self.ctx).unwrap();
        self.send(events);
    }

    fn line(&mut self, kind: &str, payload: Value, at: u64) {
        self.trace.push(format!("{kind} {payload}"));
        let line = serde_json::to_vec(&json!({"timestamp":at,"type":kind,"payload":payload})).unwrap();
        let events = self.adapter.decode_record(&mut self.stream, &line, &self.ctx).unwrap();
        self.lines.push(line);
        self.send(events);
    }

    /// Of a long rollout only the header and the last part are read again, so the start of the turn can be missing.
    fn restart(&mut self, whole: bool) {
        self.trace.push(format!("restart, whole rollout: {whole}"));
        let mut core = Collector::new(self.clock.clone(), 1);
        core.restore_pending(self.core.pending_alerts()).unwrap();
        core.restore_resumed_sessions(self.core.resumed_sessions().clone()).unwrap();
        self.adapter = CodexAdapter::new();
        self.stream = RolloutStream::default();
        let mut history = Vec::new();
        for line in &self.lines {
            if !whole && !String::from_utf8_lossy(line).contains("session_meta") { continue; }
            history.extend(self.adapter.decode_record(&mut self.stream, line, &self.ctx).unwrap());
        }
        self.observe(core.rebuild(history).unwrap());
        self.core = core;
    }

    fn check(&self, state: AgentState, parent: bool, bells: &[MomentKind]) {
        let snapshot = self.core.snapshot();
        let id = self.ctx.instance(Tool::Codex, "thread");
        let agent = snapshot.agents.iter().find(|a| a.id == id)
            .unwrap_or_else(|| panic!("lost thread {:?}", self.trace));
        assert_eq!(agent.state, state, "{:?}", self.trace);
        assert_eq!(agent.parent, parent.then(|| self.ctx.instance(Tool::Codex, "parent")), "{:?}", self.trace);
        assert_eq!(snapshot.attention.needs_you, u8::from(state == AgentState::NeedsYou), "{:?}", self.trace);
        assert_eq!(self.bells, bells, "{:?}", self.trace);
    }
}

#[test]
fn random_orders_follow_the_callers() {
    use AgentState::{Error, NeedsYou, Working, YourTurn};
    let seed = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(37u64);
    let cases = std::env::var("FUZZ_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(512u64);
    for case in 0..cases {
        let mut bits = seed ^ (case + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut pick = |n| {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            bits % n
        };
        let mut run = Run::new(seed, case);
        let helper = pick(3) == 0;
        let resumed = !helper && pick(2) == 0;
        let meta = if helper || resumed {
            run.hook("SessionStart", json!({"session_id":"parent","source":"startup"}));
            json!({"id":"thread","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}}})
        } else {
            json!({"id":"thread","source":"cli"})
        };
        let early_header = pick(2) == 0;
        if early_header { run.line("session_meta", meta.clone(), NOW); }
        let mut session = json!({"session_id":"thread","turn_id":"t"});
        if helper {
            session = json!({"session_id":"parent","agent_id":"thread","turn_id":"t","agent_type":"worker"});
            run.hook("SubagentStart", session.clone());
        }
        if resumed {
            // Only an explicit standalone start identifies this as a new root.
            run.hook("SessionStart", json!({"session_id":"thread","source":"resume"}));
        }
        if !helper { run.hook("UserPromptSubmit", session.clone()); }
        if !early_header { run.line("session_meta", meta, NOW); }
        run.clock.advance(2_100);
        let start = json!({"type":"task_started","turn_id":"t","started_at":NOW / 1000});
        let late = pick(2) == 0;
        if !late { run.line("event_msg", start.clone(), NOW); }
        // Restricted helpers cannot ask a blocking question. They can need permission.
        let question = pick(3) == 0 && !helper;
        let tool = if question { "request_user_input" } else { "Bash" };
        let mut calls = vec!["a"];
        if !question && pick(2) == 0 { calls.push("b"); }
        if pick(2) == 0 { calls.reverse(); }
        let call = |id: &str| {
            let mut body = session.clone();
            body["tool_name"] = json!(tool);
            body["tool_use_id"] = json!(id);
            body
        };
        for id in &calls {
            run.hook("PreToolUse", call(id));
            if !question { run.check(Working, helper, &[]); }
        }
        let mut waiting = Vec::new();
        let mut bells = Vec::new();
        for id in &calls {
            if waiting.is_empty() { bells.push(MomentKind::NeedsYou); }
            waiting.push(*id);
            if !question {
                let mut ask = session.clone();
                ask["tool_name"] = json!(tool);
                run.hook("PermissionRequest", ask);
            }
            run.check(NeedsYou, helper, &bells);
        }
        if late {
            let delay = pick(10_000);
            run.clock.advance(delay);
            run.trace.push(format!("delay {delay}"));
            run.line("event_msg", start, NOW);
            run.check(NeedsYou, helper, &bells);
        }
        if question {
            run.line("response_item", json!({"type":"function_call","name":tool,"call_id":"a"}), NOW + 1);
        }
        let jump = (pick(3) as i64 - 1) * 60_000;
        run.trace.push(format!("wall {jump}"));
        run.clock.set_wall(run.clock.now_ms().saturating_add_signed(jump));
        let outputs = run.core.tick();
        run.observe(outputs);
        run.check(NeedsYou, helper, &bells);
        if waiting.len() == 1 && pick(2) == 0 {
            run.restart(pick(2) == 0);
            run.check(NeedsYou, helper, &bells);
        }
        if resumed {
            run.hook("SessionEnd", json!({"session_id":"parent","reason":"exit"}));
            run.check(NeedsYou, false, &bells);
        }
        // Escape stops the turn at any moment. For a helper no hook says so, only the rollout.
        let stop_with = if pick(4) == 0 { Some(pick(waiting.len() as u64 + 1) as usize) } else { None };
        while !waiting.is_empty() && stop_with != Some(waiting.len()) {
            let id = waiting.swap_remove(pick(waiting.len() as u64) as usize);
            if question && pick(2) == 0 {
                // A rejected question can have a durable output and no post hook.
                run.line("response_item", json!({"type":"function_call_output","call_id":id}), run.clock.now_ms());
            } else {
                run.hook("PostToolUse", call(id));
            }
            run.check(if waiting.is_empty() { Working } else { NeedsYou }, helper, &bells);
            if waiting.len() == 1 && pick(2) == 0 {
                run.restart(pick(2) == 0);
                run.check(NeedsYou, helper, &bells);
            }
        }
        if stop_with.is_some() {
            let delay = pick(10_000);
            run.clock.advance(delay);
            run.trace.push(format!("delay {delay}"));
            for _ in 0..2 {
                run.line("event_msg", json!({"type":"turn_aborted","turn_id":"t","reason":"interrupted"}), run.clock.now_ms());
                run.check(YourTurn, helper, &bells);
            }
            continue;
        }
        if pick(3) == 0 {
            // Hooks run in the background, so one of an earlier turn can come late.
            let mut old = call("old");
            old["turn_id"] = json!("before");
            run.hook("PostToolUse", old);
            run.check(Working, helper, &bells);
        }
        if pick(2) == 0 {
            // The model can think for minutes without a hook. Its turn is open all the time.
            run.clock.advance(100_000);
            let outputs = run.core.tick();
            run.observe(outputs);
            run.check(Working, helper, &bells);
        }
        if helper {
            run.hook("SubagentStop", session);
            let snapshot = run.core.snapshot();
            let child = run.ctx.instance(Tool::Codex, "thread");
            assert!(!snapshot.agents.iter().any(|a| a.id == child), "{:?}", run.trace);
            assert_eq!(snapshot.attention.needs_you, 0, "{:?}", run.trace);
            assert_eq!(run.bells, bells, "{:?}", run.trace);
            continue;
        }
        let mut end = json!({"type":"task_complete","turn_id":"t"});
        let state = if pick(3) == 0 {
            end["error"] = json!({"codex_error_info":"unauthorized"});
            bells.push(MomentKind::Error);
            Error
        } else {
            run.hook("Stop", session);
            bells.push(MomentKind::TurnEnd);
            run.check(YourTurn, false, &bells);
            YourTurn
        };
        for _ in 0..2 {
            run.line("event_msg", end.clone(), run.clock.now_ms());
            run.check(state, false, &bells);
        }
    }
}
