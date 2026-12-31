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


#[test]
fn an_idless_opencode_reply_closes_the_only_open_request() {
    let mut run = Run::new();
    run.post("permission.asked", Some("a"));
    run.post("permission.replied", None);
    assert_eq!(run.state(), AgentState::Working);
}

// An answer without a request id cannot say which request it closed, but it did close one:
// the session keeps waiting on the other, and the next such answer ends the wait.
#[test]
fn two_idless_opencode_replies_close_two_open_requests_one_at_a_time() {
    let mut run = Run::new();
    run.post("permission.asked", Some("a"));
    run.post("permission.asked", Some("b"));
    run.post("permission.replied", None);
    assert_eq!(run.state(), AgentState::NeedsYou);
    run.post("permission.replied", None);
    assert_eq!(run.state(), AgentState::Working);
}

#[test]
fn two_idless_opencode_replies_close_mixed_kinds_one_at_a_time() {
    let mut run = Run::new();
    run.post("permission.asked", Some("a"));
    run.post("question.asked", Some("b"));
    run.post("question.replied", None);
    assert_eq!(run.state(), AgentState::NeedsYou);
    run.post("permission.replied", None);
    assert_eq!(run.state(), AgentState::Working);
}

// The start of the turn can land after the first request of that turn. A start after the request is a new prompt.
#[test]
fn a_delayed_start_does_not_answer_the_request() {
    let mut run = Run::new();
    let start = |run: &mut Run, et: u64| {
        let body = json!({"v":1, "agent":"opencode", "sid":sha256_hex("session"), "type":"session.busy", "et":et});
        for event in run.adapter.map_hook(&serde_json::to_vec(&body).unwrap(), &run.ctx).unwrap() { run.core.ingest(event).unwrap(); }
    };
    let asked = run.ctx.now_ms();
    run.post("permission.asked", Some("a"));
    start(&mut run, asked - 500);
    assert_eq!(run.state(), AgentState::NeedsYou);
    start(&mut run, asked + 500);
    assert_eq!(run.state(), AgentState::Working);
}

#[test]
fn random_plugin_orders_match_open_requests() {
    // The agent asks once per id. It may receive a reply before the plugin's first
    // successful POST. In that case only the stale ask (and possibly a retry) remains.
    let seed = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(37u64);
    let cases = std::env::var("FUZZ_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(512u64);
    for case in 0..cases {
        let mut bits = seed ^ (case + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut pick = |n: usize| {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            bits as usize % n
        };
        let mut run = Run::new();
        run.post("session.busy", None);
        let mut open = Vec::new();
        let mut retries = Vec::new();
        let mut trace = Vec::new();
        let mut remaining = 2 + pick(5);
        while remaining > 0 || !open.is_empty() || !retries.is_empty() {
            let (kind, id, ring) = if !retries.is_empty() && pick(3) == 0 {
                retries.swap_remove(pick(retries.len()))
            } else if remaining > 0 && (open.is_empty() || pick(2) == 0) {
                remaining -= 1;
                let id = ["a", "b", "c", "d", "e", "f"][remaining];
                let (ask, reply) = if pick(2) == 0 {
                    ("permission.asked", "permission.replied")
                } else {
                    ("question.asked", "question.replied")
                };
                if pick(4) == 0 {
                    retries.push((ask, id, false));
                    (reply, id, false)
                } else {
                    open.push((reply, id));
                    if pick(2) == 0 { retries.push((ask, id, false)); }
                    (ask, id, true)
                }
            } else if !open.is_empty() {
                let (reply, id) = open.swap_remove(pick(open.len()));
                (reply, id, false)
            } else {
                retries.pop().unwrap()
            };
            trace.push((kind, id));
            let moments = run.post(kind, Some(id));
            let rings = moments.iter().filter(|&&m| m == MomentKind::NeedsYou).count();
            assert_eq!(rings, usize::from(ring), "seed {seed} case {case} {trace:?}");
            let state = if open.is_empty() { AgentState::Working } else { AgentState::NeedsYou };
            assert_eq!(run.state(), state, "seed {seed} case {case} {trace:?}");
            if pick(3) == 0 {
                run.post("tool.after", None);
                assert_eq!(run.state(), state, "parallel tool, seed {seed} case {case} {trace:?}");
            }
        }
        let (end, state, notice) = if pick(2) == 0 {
            ("session.idle", AgentState::YourTurn, MomentKind::TurnEnd)
        } else {
            ("session.error", AgentState::Error, MomentKind::Error)
        };
        for count in [1, 0] {
            let moments = run.post(end, None);
            assert_eq!(moments.iter().filter(|&&m| m == notice).count(), count, "seed {seed} case {case}");
            assert_eq!(run.state(), state, "seed {seed} case {case}");
        }
    }
}
