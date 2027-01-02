//! Claude's per-process file is a current observation, never a second hook request.
use super::*;

pub(super) fn observation(e: &AgentEvent) -> bool {
    e.agent == Tool::Claude && e.source == EventSource::Poll && e.confidence == Confidence::Inferred
        && matches!(e.kind, E::NeedsPermission | E::NeedsAnswer | E::Answered)
}

// One file scan plus a margin. The session file may still describe the
// just-answered hook, or another request that has no hook of its own.
const ANSWER_HOLD_MS: u64 = 2_000;

impl Collector {
    pub(super) fn hold_dialog(&mut self, session: &str, wall: u64, mono: u64) {
        if let Some(i) = self.instances.get_mut(session) {
            i.claude_hold = Some((wall, mono.saturating_add(ANSWER_HOLD_MS)));
        }
    }

    pub(super) fn observe_dialog(&mut self, e: &AgentEvent, wall: u64, mono: u64) -> Result<Vec<Moment>, CoreError> {
        let mut moments = Vec::new();
        if e.kind == E::Answered {
            if let Some(i) = self.instances.get_mut(&e.instance) {
                if i.claude_dialog.take().is_some() { self.dirty = true; }
                // Only a newer busy or idle observation can retire a saved reminder.
                // The session file cannot say whether a helper has been answered.
                if i.view.state == S::NeedsYou && e.et.is_some_and(|at| at > i.alert_at) {
                    let mut m = notice(M::Answered, wall, Some(i));
                    m.request_id = i.view.request_id.clone();
                    moments.push(m);
                    i.state(S::Unknown, wall, mono, Confidence::Inferred);
                    self.dirty = true;
                }
            }
        } else {
            self.ensure(e, wall, mono, false)?;
            let reason = if e.kind == E::NeedsAnswer { NeedsYouReason::Question } else { NeedsYouReason::Permission };
            let i = self.instances.get_mut(&e.instance).unwrap();
            i.claude_dialog = Some((reason, wall));
            if i.claude_hold.is_some_and(|(answer, _)| e.et.is_some_and(|at| at > answer)) {
                i.claude_hold = None;
            }
            self.dirty = true;
        }
        Ok(moments)
    }
}
