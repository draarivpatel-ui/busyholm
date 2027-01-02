//! Pure attention decision for Settings `strip.only_when_needed`.
use busyholm_contracts::snapshot::AgentState;
use busyholm_contracts::Snapshot;

/// Dwell before hiding after the last attention state clears, so a short answer does not flicker.
pub const HIDE_AFTER_SECS: u64 = 4;

/// True while the strip can tell the user something that needs attention: a permission or answer,
/// an error, or a usage limit. The count and the agents are both checked because the count's equality
/// with the agents is a producer invariant rather than something the schema can enforce.
pub fn needed(s: &Snapshot) -> bool {
    s.attention.needs_you > 0
        || s.agents
            .iter()
            .any(|a| matches!(a.state, AgentState::NeedsYou | AgentState::Error | AgentState::Limited))
}
