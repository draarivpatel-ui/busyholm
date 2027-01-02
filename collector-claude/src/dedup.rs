//! Cross-source dedup (SPEC Revision 1): one completed-turn event per turn whichever
//! source reports it first, one alert per request, late notifications for an answered
//! request ignored.
//!
//! Everything is keyed by salted ids; nothing here holds a raw id or text.

use std::collections::{HashMap, VecDeque};
use collector::{Clock, SystemClock};

use busyholm_contracts::agent_event::{EventKind, EventSource, Notification};
use busyholm_contracts::common::{Confidence, InstanceId};

use crate::PendingEvent;

/// A copy of a completed turn or an error from another source this soon is a duplicate
/// when the turn id cannot tell the two apart.
const UNKEYED_WINDOW_MS: u64 = 10_000;
/// How late a hook can come in.
const HOOK_DELAY_MS: u64 = 5_000;
/// A Claude `permission_prompt` notification comes after about 6 s, and not at all when the request was answered
/// before (code.claude.com/docs/en/hooks). So only one that crosses with the answer is a late copy; any other is a
/// request that has no hook of its own, such as a sandboxed command's network access.
const LATE_NOTIFICATION_MS: u64 = 2_000;
const SEEN_TURNS: usize = 32;
const SEEN_REQUESTS: usize = 32;
const MAX_INSTANCES: usize = 4096;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DedupStats {
    pub turn_dupes: u64,
    pub request_dupes: u64,
    pub late_notifications: u64,
    pub ended_dupes: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReqKind {
    Permission,
    Question,
}

struct Req {
    kind: ReqKind,
    id: Option<String>,
    asked_at: u64,
    answered_at: Option<u64>,
    /// Only inferred copies so far (the registry's waiting status): the collector raised no alert from them.
    inferred: bool,
}

#[derive(Clone)]
struct Reopen {
    at: u64,
    turn: Option<String>,
}

#[derive(Default)]
struct Inst {
    open_turn: bool,
    turn_generation: u64,
    current_turn: Option<String>,
    /// When the current turn began, in the clock of the person's computer: the transcript's own time, or when its hook came.
    turn_began: Option<u64>,
    ended: bool,
    seen_end_turns: VecDeque<String>,
    last_end: Option<(Option<String>, EventSource, u64, u64)>,
    last_terminal: Option<(EventKind, EventSource, u64, u64)>,
    /// When a hook asked after the end of this turn: the stop was blocked, and the next Stop hook is the real one.
    reopened: Option<Reopen>,
    reqs: Vec<Req>,
    answered_requests: VecDeque<String>,
}

impl Inst {
    fn answer_requests(&mut self, mono_ms: u64, answer: Option<&PendingEvent>) {
        let request = answer.and_then(|e| e.request_id.as_ref());
        // A file change can predate a hook even when we read it afterwards.
        let changed = answer.filter(|e| matches!(e.source, EventSource::Registry | EventSource::Poll)).and_then(|e| e.et);
        for r in &mut self.reqs {
            let other_tool = matches!((&r.id, request), (Some(a), Some(b)) if a != b);
            if other_tool || r.answered_at.is_some() || changed.is_some_and(|at| at <= r.asked_at) {
                continue;
            }
            r.answered_at = Some(mono_ms);
            if let Some(id) = &r.id {
                self.answered_requests.push_back(id.clone());
                if self.answered_requests.len() > SEEN_REQUESTS {
                    self.answered_requests.pop_front();
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Dedup {
    pub stats: DedupStats,
    insts: HashMap<InstanceId, Inst>,
}

impl std::fmt::Debug for Dedup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dedup").field("stats", &self.stats).field("instances", &self.insts.len()).finish()
    }
}

fn is_fallback_notification(ev: &PendingEvent) -> bool {
    ev.source == EventSource::Registry
        || matches!(
            ev.detail.as_ref().and_then(|d| d.notification),
            Some(
                Notification::PermissionPrompt
                    | Notification::ElicitationDialog
                    | Notification::ElicitationUrlDialog
                    | Notification::AgentNeedsInput
            )
        )
}

impl Dedup {
    pub fn new() -> Dedup {
        Dedup::default()
    }

    /// A turn is open for this instance (started, not yet ended).
    pub fn has_open_turn(&self, instance: &InstanceId) -> bool {
        self.insts.get(instance).is_some_and(|i| i.open_turn)
    }

    /// Observe every event in arrival order; `false` means drop it.
    pub fn admit(&mut self, ev: &PendingEvent) -> bool {
        self.admit_at(ev, SystemClock.monotonic_ms())
    }

    /// The adapter supplies the collector's monotonic clock; tests can advance it explicitly.
    pub fn admit_at(&mut self, ev: &PendingEvent, mono_ms: u64) -> bool {
        self.admit_at_with(ev, mono_ms, None)
    }

    /// `stop_hook_active` is hook evidence kept outside the wire event. Non-hook sources pass `None`.
    pub fn admit_at_with(&mut self, ev: &PendingEvent, mono_ms: u64, stop_hook_active: Option<bool>) -> bool {
        if self.insts.len() > MAX_INSTANCES {
            self.insts.retain(|_, i| !i.ended);
        }
        let now = ev.t;
        let st = self.insts.entry(ev.instance.clone()).or_default();
        match ev.kind {
            EventKind::SessionStart => {
                st.ended = false;
            }
            EventKind::SessionEnd => {
                if st.ended {
                    self.stats.ended_dupes += 1;
                    return false;
                }
                st.ended = true;
                st.open_turn = false;
            }
            EventKind::TurnStart => {
                let new_turn = match (&st.current_turn, &ev.turn_id) {
                    (Some(a), Some(b)) => a != b,
                    _ => !st.open_turn,
                };
                if new_turn {
                    st.reopened = None;
                    st.turn_generation = st.turn_generation.wrapping_add(1);
                    st.current_turn = ev.turn_id.clone();
                    st.turn_began = None;
                } else if st.current_turn.is_none() {
                    st.current_turn = ev.turn_id.clone();
                }
                let began = ev.et.unwrap_or(now);
                st.turn_began = Some(st.turn_began.map_or(began, |known| known.min(began)));
                st.open_turn = true;
                // A new prompt answers whatever was pending.
                st.answer_requests(mono_ms, None);
            }
            EventKind::TurnEnd => {
                let id = ev.turn_id.clone();
                // A transcript is found up to a few seconds after the first hook. An end in it from before the current
                // turn began belongs to the turn before, whose Stop hook has told it already. Taken for an end of this
                // turn, it would make the next request look like a blocked stop that goes on, and the real Stop hook
                // would be dropped.
                if ev.source == EventSource::Log && st.open_turn && (id.is_none() || id != st.current_turn)
                    && st.last_end.as_ref().is_some_and(|end| end.1 == EventSource::Hook)
                    && matches!((ev.et, st.turn_began), (Some(et), Some(began)) if et < began) {
                    self.stats.turn_dupes += 1;
                    return false;
                }
                // Only a hook: the transcript can still bring a late copy of the blocked stop. Claude marks
                // the blocked attempt `stop_hook_active: false` and the real end of the continuation true.
                // A false copy is dropped only when both turn ids name the reopened turn: a background wake
                // is a new prompt, so its real end is false too.
                if ev.source == EventSource::Hook {
                    let (same, unkeyed) = st.reopened.as_ref().map(|reopen| {
                        (
                            matches!((&reopen.turn, id.as_ref()), (Some(a), Some(b)) if a == b),
                            reopen.turn.is_none() || id.is_none(),
                        )
                    }).unwrap_or((false, false));
                    if same && stop_hook_active == Some(false) {
                        self.stats.turn_dupes += 1;
                        return false;
                    }
                    if same || unkeyed {
                        st.reopened = None;
                        st.seen_end_turns.retain(|seen| Some(seen) != id.as_ref());
                    }
                }
                // Without a turn id only its own time tells such a copy from the real end. A hook can come in a moment
                // after what it tells about, so a time shortly before the request proves nothing.
                let after_request = match (st.reopened.as_ref().map(|r| r.at), ev.et) {
                    (Some(at), Some(et)) if ev.source == EventSource::Log && et >= at => Some(true),
                    (Some(at), Some(et)) if ev.source == EventSource::Log && et + HOOK_DELAY_MS < at => Some(false),
                    _ => None,
                };
                if after_request == Some(false) {
                    self.stats.turn_dupes += 1;
                    return false;
                }
                // The Stop hook after the transcript's copy of the same turn still goes out: the collector may
                // have refused that copy (a hook spoke moments before), and its own completion dedup keeps a
                // turn it already counted from counting twice.
                let hook_after_log = ev.source == EventSource::Hook
                    && st.last_end.as_ref().is_some_and(|(last_id, last_src, _, generation)| *last_src == EventSource::Log
                        && *generation == st.turn_generation && (last_id.is_none() || id.is_none() || *last_id == id));
                if let Some(id) = &id {
                    if st.seen_end_turns.contains(id) && !hook_after_log {
                        self.stats.turn_dupes += 1;
                        return false;
                    }
                }
                if let Some((last_id, last_src, last_t, generation)) = &st.last_end {
                    let unkeyed = last_id.is_none() || id.is_none();
                    if *generation == st.turn_generation && unkeyed && *last_src != ev.source && after_request.is_none()
                        && now.abs_diff(*last_t) <= UNKEYED_WINDOW_MS && !hook_after_log {
                        self.stats.turn_dupes += 1;
                        return false;
                    }
                }
                if let Some(id) = id.clone() {
                    st.seen_end_turns.push_back(id);
                    if st.seen_end_turns.len() > SEEN_TURNS {
                        st.seen_end_turns.pop_front();
                    }
                }
                st.last_end = Some((id, ev.source, now, st.turn_generation));
                st.open_turn = false;
                st.answer_requests(mono_ms, None);
            }
            EventKind::TurnInterrupted | EventKind::Error | EventKind::LimitHit => {
                if matches!(ev.kind, EventKind::Error | EventKind::LimitHit) {
                    if let Some((k, src, t, generation)) = &st.last_terminal {
                        // The transcript's copy of a limit is the one that tells when it ends.
                        let tells_end = ev.source == EventSource::Log && ev.limit.as_ref().is_some_and(|l| l.resets_at.is_some());
                        if *generation == st.turn_generation && *k == ev.kind && *src != ev.source && !tells_end
                            && now.abs_diff(*t) <= UNKEYED_WINDOW_MS {
                            self.stats.turn_dupes += 1;
                            return false;
                        }
                    }
                    st.last_terminal = Some((ev.kind, ev.source, now, st.turn_generation));
                }
                st.open_turn = false;
                st.answer_requests(mono_ms, None);
            }
            EventKind::NeedsPermission | EventKind::NeedsAnswer => {
                let kind = if ev.kind == EventKind::NeedsPermission { ReqKind::Permission } else { ReqKind::Question };
                let weak = is_fallback_notification(ev);
                let inferred = ev.confidence != Confidence::Exact;
                if ev.request_id.as_ref().is_some_and(|id| st.answered_requests.contains(id)) {
                    self.stats.late_notifications += 1;
                    return false;
                }
                // Claude Code reminds of an open question with the notification of a permission.
                if weak && kind == ReqKind::Permission && ev.source == EventSource::Hook
                    && st.reqs.iter().any(|r| r.kind == ReqKind::Question && r.answered_at.is_none() && !r.inferred) {
                    self.stats.request_dupes += 1;
                    return false;
                }
                let request = Req { kind, id: ev.request_id.clone(), asked_at: now, answered_at: None, inferred };
                let existing = st.reqs.iter_mut().find(|r| r.kind == kind);
                match existing {
                    Some(r) if r.answered_at.is_none() => {
                        let same = match (&r.id, &ev.request_id) {
                            (Some(a), Some(b)) => a == b,
                            _ => true,
                        };
                        if same {
                            if r.id.is_none() {
                                r.id = ev.request_id.clone(); // a hook identity upgrades a fallback alert
                            }
                            // An exact copy after inferred ones is the first that can raise the alert.
                            if !r.inferred || inferred {
                                self.stats.request_dupes += 1;
                                return false;
                            }
                            r.inferred = false;
                            r.asked_at = now;
                        } else {
                            *r = request;
                        }
                    }
                    Some(r) => {
                        if weak && ev.request_id.is_none()
                            && mono_ms.saturating_sub(r.answered_at.unwrap()) <= LATE_NOTIFICATION_MS {
                            self.stats.late_notifications += 1;
                            return false;
                        }
                        *r = request;
                    }
                    None => st.reqs.push(request),
                }
                let after_end = st.last_end.as_ref().is_some_and(|end| end.3 == st.turn_generation);
                let last_end_turn = if after_end {
                    st.last_end.as_ref().and_then(|end| end.0.clone())
                } else {
                    None
                };
                if ev.source == EventSource::Hook && after_end {
                    let different_turn = matches!((&last_end_turn, &ev.turn_id), (Some(a), Some(b)) if a != b);
                    if different_turn {
                        // A permission request is synchronous evidence of the turn it names. When that is not
                        // the ended turn, this is a new turn whose prompt hook was missed, not a blocked stop
                        // that went on.
                        st.reopened = None;
                        st.turn_generation = st.turn_generation.wrapping_add(1);
                        st.current_turn = ev.turn_id.clone();
                        st.turn_began = Some(now);
                    } else {
                        st.reopened = Some(Reopen { at: now, turn: ev.turn_id.clone().or(last_end_turn) });
                    }
                }
                st.open_turn = true;
            }
            EventKind::Answered | EventKind::ToolEnd => {
                if ev.kind == EventKind::ToolEnd && ev.request_id.is_none()
                    && st.reqs.iter().any(|r| r.answered_at.is_none() && r.id.is_some()) {
                    return false;
                }
                st.answer_requests(mono_ms, Some(ev));
            }
            _ => {}
        }
        true
    }
}
