//! A finished turn counts exactly once whichever of its two copies (the transcript line and the Stop hook)
//! arrives first, including when the collector refuses the transcript copy because a hook spoke moments ago.
mod common;
use common::*;

use std::io::Write;
use std::sync::Arc;

use busyholm_contracts::moment::MomentKind;
use busyholm_contracts::snapshot::AgentState;
use collector::{Clock, Adapter, AdapterContext, Collector, CollectorOutput, FakeClock, IdentityHasher};
use collector_claude::{ClaudeAdapter, ClaudeConfig};
use collector_claude::fsx::Fsx;
use serde_json::json;

fn turn_ends(out: Vec<CollectorOutput>) -> usize {
    out.into_iter().filter(|o| matches!(o, CollectorOutput::Moment(m) if m.kind == MomentKind::TurnEnd)).count()
}

#[test]
fn a_turn_counts_once_in_either_order_and_after_any_gap() {
    for (transcript_first, gap_ms) in [(true, 1_000), (true, 6_000), (false, 1_000)] {
        let scratch = Scratch::new("turn-end-order");
        let transcript = scratch.join("projects/synthetic/synthetic-session.jsonl");
        std::fs::write(&transcript, b"").unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([7; 32]) };
        let mut adapter = ClaudeAdapter::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
        let mut collector = Collector::new(clock.clone(), 17);
        assert!(adapter.poll(&ctx).unwrap().is_empty());
        let mut ends = 0;
        let hook = |adapter: &mut ClaudeAdapter, collector: &mut Collector, body: serde_json::Value| {
            let mut n = 0;
            for event in adapter.map_hook(body.to_string().as_bytes(), &ctx).unwrap() { n += turn_ends(collector.ingest(event).unwrap()); }
            n
        };
        let log = |adapter: &mut ClaudeAdapter, collector: &mut Collector| {
            let mut f = std::fs::OpenOptions::new().append(true).open(&transcript).unwrap();
            writeln!(f, "{}", json!({"type":"user","sessionId":"synthetic-session","promptId":"turn-a","origin":{"kind":"human"},"message":{"role":"user","content":"x"}})).unwrap();
            writeln!(f, "{}", json!({"type":"assistant","sessionId":"synthetic-session","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"x"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}})).unwrap();
            let mut n = 0;
            for event in adapter.poll(&ctx).unwrap() { n += turn_ends(collector.ingest(event).unwrap()); }
            n
        };
        let stop = json!({"hook_event_name":"Stop","session_id":"synthetic-session","prompt_id":"turn-a"});
        ends += hook(&mut adapter, &mut collector, json!({"hook_event_name":"UserPromptSubmit","session_id":"synthetic-session","prompt_id":"turn-a"}));
        clock.advance(gap_ms);
        if transcript_first {
            ends += log(&mut adapter, &mut collector);
            clock.advance(80);
            ends += hook(&mut adapter, &mut collector, stop);
        } else {
            ends += hook(&mut adapter, &mut collector, stop);
            clock.advance(80);
            ends += log(&mut adapter, &mut collector);
        }
        let label = format!("transcript_first={transcript_first} gap={gap_ms}");
        assert_eq!(ends, 1, "{label}: one finished turn");
        assert_eq!(collector.snapshot().agents[0].state, AgentState::YourTurn, "{label}");
    }
}

/// The transcript of a session is found a few seconds after its first hook. When the person has sent the next prompt
/// by then, the end of the first turn is read in the middle of the second one. It is over already and says nothing
/// about the turn that runs: the Stop hook of that turn still ends it.
#[test]
fn a_late_read_end_of_the_turn_before_does_not_swallow_the_real_end() {
    for asks_again in [false, true] {
        let scratch = Scratch::new("late-end-of-turn-before");
        let transcript = scratch.join("projects/synthetic/synthetic-session.jsonl");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new([7; 32]) };
        let mut adapter = ClaudeAdapter::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
        let mut collector = Collector::new(clock.clone(), 17);
        assert!(adapter.poll(&ctx).unwrap().is_empty());
        let hook = |adapter: &mut ClaudeAdapter, collector: &mut Collector, name: &str, turn: &str| {
            let mut body = json!({"hook_event_name":name,"session_id":"synthetic-session","prompt_id":turn});
            if name == "Stop" { body["stop_hook_active"] = json!(false); }
            if name == "PermissionRequest" || name == "PostToolUse" { body["tool_name"] = json!("Bash"); }
            if name == "PostToolUse" { body["tool_use_id"] = json!("tool-synthetic"); }
            let mut n = 0;
            for event in adapter.map_hook(body.to_string().as_bytes(), &ctx).unwrap() { n += turn_ends(collector.ingest(event).unwrap()); }
            n
        };
        let mut ends = 0;
        clock.advance(4_000); // the next look for new files comes 5 s after the last
        ends += hook(&mut adapter, &mut collector, "UserPromptSubmit", "turn-a");
        clock.advance(200);
        let ms = clock.now_ms() - NOW + 40_000; // NOW is 12:01:40
        let first_end = format!("2026-10-12T12:01:{:02}.{:03}Z", ms / 1000, ms % 1000);
        ends += hook(&mut adapter, &mut collector, "Stop", "turn-a");
        clock.advance(800);
        ends += hook(&mut adapter, &mut collector, "UserPromptSubmit", "turn-b");
        clock.advance(100);
        if asks_again { ends += hook(&mut adapter, &mut collector, "PermissionRequest", "turn-b"); }
        // Only now is the file there, and its first turn has no prompt id of its own.
        std::fs::write(&transcript, format!("{}\n", json!({"type":"assistant","sessionId":"synthetic-session","timestamp":first_end,"message":{"id":"m","role":"assistant","content":[{"type":"text","text":"x"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}}))).unwrap();
        clock.advance(100);
        for event in adapter.poll(&ctx).unwrap() { ends += turn_ends(collector.ingest(event).unwrap()); }
        assert_eq!(ends, 1, "asks_again={asks_again}: the first turn counted once");
        if asks_again {
            clock.advance(1_000);
            ends += hook(&mut adapter, &mut collector, "PostToolUse", "turn-b");
        }
        clock.advance(20);
        ends += hook(&mut adapter, &mut collector, "PermissionRequest", "turn-b");
        clock.advance(1_000);
        ends += hook(&mut adapter, &mut collector, "PostToolUse", "turn-b");
        clock.advance(30);
        ends += hook(&mut adapter, &mut collector, "Stop", "turn-b");
        assert_eq!(collector.snapshot().agents[0].state, AgentState::YourTurn, "asks_again={asks_again}: the second turn is over");
        assert_eq!(ends, 2, "asks_again={asks_again}: both turns counted");
    }
}
