//! Claude's per-process file is a current observation, never a second hook request.
use super::*;

pub(super) fn observation(e: &AgentEvent) -> bool {
    e.agent == Tool::Claude && e.source == EventSource::Poll && e.confidence == Confidence::Inferred
        && matches!(e.kind, E::NeedsPermission | E::NeedsAnswer | E::Answered)
}

impl Collector {
    pub(super) fn observe_dialog(&mut self, e: &AgentEvent, wall: u64, mono: u64) -> Result<Vec<Moment>, CoreError> {
        let mut moments = Vec::new();
        if e.kind == E::Answered {
            if let Some(i) = self.instances.get_mut(&e.instance) {
                if i.claude_dialog.take().is_some() { self.dirty = true; }
            }
            // An older saved reminder can survive Escape while Busyholm is closed. Only
            // positive, newer evidence can close a hook. A missing file alone cannot.
            for i in self.instances.values_mut().filter(|i| i.view.tool == Tool::Claude
                && i.view.root_id == e.root_id && i.view.session_id.as_ref() == Some(&e.instance)
                && i.view.state == S::NeedsYou && e.et.is_some_and(|at| at > i.alert_at)) {
                // Close the notifier episode now. A new request may come before the
                // next snapshot, even before the strip has drawn this one.
                let mut m = notice(M::Answered, wall, Some(i));
                m.request_id = i.view.request_id.clone();
                moments.push(m);
                i.state(S::Unknown, wall, mono, Confidence::Inferred);
                self.dirty = true;
            }
        } else {
            self.ensure(e, wall, mono, false)?;
            let reason = if e.kind == E::NeedsAnswer { NeedsYouReason::Question } else { NeedsYouReason::Permission };
            self.instances.get_mut(&e.instance).unwrap().claude_dialog = Some((reason, wall));
            self.dirty = true;
        }
        Ok(moments)
    }
}
