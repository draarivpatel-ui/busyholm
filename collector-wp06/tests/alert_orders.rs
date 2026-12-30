//! Exercise the same request and session digests that the OpenCode plugin posts.
use std::sync::Arc;
use collector::{Adapter, AdapterContext, Collector, CollectorOutput, FakeClock, IdentityHasher};
use collector::contracts::{moment::MomentKind, snapshot::AgentState};
use collector_wp06::{sha256_hex, OpenCodeAdapter};
use serde_json::json;

struct Run {
    ctx: AdapterContext,
    adapter: OpenCodeAdapter,
    core: Collector,
}

impl Run {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::new(1_791_806_400_000));
        let ctx = AdapterContext {
            clock: clock.clone(),
            identities: IdentityHasher::new(collector::private_io::random().unwrap()),
        };
        Self { ctx, adapter: OpenCodeAdapter::new("root".into()), core: Collector::new(clock, 1) }
    }

    fn post(&mut self, kind: &str, request: Option<&str>) -> Vec<MomentKind> {
        let mut body = json!({"v":1, "agent":"opencode", "sid":sha256_hex("session"), "type":kind});
        if let Some(id) = request { body["rid"] = json!(sha256_hex(id)); }
        if kind == "session.error" { body["error"] = json!("network"); }
        let events = self.adapter.map_hook(&serde_json::to_vec(&body).unwrap(), &self.ctx).unwrap();
        assert_eq!(events.len(), 1);
        self.core.ingest(events.into_iter().next().unwrap()).unwrap().into_iter()
            .filter_map(|output| match output {
                CollectorOutput::Moment(m) => Some(m.kind),
                _ => None,
            }).collect()
    }

    fn state(&self) -> AgentState {
        self.core.snapshot().agents[0].state
    }
}

// Posts are concurrent. An ask that got a retryable response can land after its reply.
#[test]
fn a_delayed_ask_cannot_reopen_a_replied_request() {
    let mut run = Run::new();
    run.post("permission.replied", Some("a"));
    let moments = run.post("permission.asked", Some("a"));
    assert_eq!(run.core.snapshot().attention.needs_you, 0);
    assert!(!moments.contains(&MomentKind::NeedsYou));
}

#[test]
fn answering_the_newer_request_leaves_the_first_one_open() {
    let mut run = Run::new();
    run.post("permission.asked", Some("a"));
    let first = run.core.snapshot().agents[0].request_id.clone();
    run.post("permission.asked", Some("b"));
    run.post("permission.replied", Some("b"));
    assert_eq!(run.state(), AgentState::NeedsYou);
    assert_eq!(run.core.snapshot().agents[0].request_id, first);
    run.post("permission.replied", Some("a"));
    assert_eq!(run.state(), AgentState::Working);
}
