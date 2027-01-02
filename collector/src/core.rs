use std::{cell::Cell,collections::{BTreeMap,BTreeSet,VecDeque},sync::Arc};
use busyholm_contracts::{ledger::{Backfill,LedgerDays},AgentEvent,Ledger,Snapshot,Moment,Validate,
    agent_event::{EventKind as E,EventSource,EventLimit,Notification},
    common::{Confidence,NeedsYouReason,Tool,Version,Privacy},
    snapshot::{AgentState as S,SnapshotAgent,ToolStatus,HooksStatus,Presence,Attention,Coverage,CoverageReason},
    moment::MomentKind as M,pending_alerts::{PendingAlerts,PendingAlert}};
use crate::{Clock,CollectorOutput,UsageRunout,UsageStore,ledger::{LedgerStore,Counter,Calendar,LocalCalendar},coverage::{CoverageEntry,CoverageFile,HOOK_GRACE_MS,MAX_ENTRIES,MISS_LIMIT},pending::{OpenRequest,PendingOpenRequests}};
use jiff::ToSpan;
mod claude_dialog;
// A saved 0.1.8 Codex question may use the parent-scoped ID for this exact answer.
fn matches_restored_codex_question(i:&Instance,e:&AgentEvent)->bool {
    i.restored&&i.view.reason==Some(NeedsYouReason::Question)&&i.view.root_id==e.root_id
        &&e.detail.as_ref().and_then(|d|d.legacy_codex_request.as_ref())
            .is_some_and(|legacy|i.view.request_id.as_ref()==Some(legacy))
}

const FRESH:u64=5000;
const QUIET:u64=1800000;
// A Claude permission notification comes about 6 s after the request. Within 2 s of the turn end it can
// still be a copy of a request that was just answered; after that it is the only sign of a request no hook names.
const NETWORK_NOTIFICATION_MS:u64=2000;
/// Agents in the list at the same time.
const MAX_INSTANCES:usize=64;
const MAX_RESUMED_SESSIONS:usize=256;

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum CoreError {InvalidEvent,Capacity,IdentityConflict}
struct Instance {
    view:SnapshotAgent, state_at:u64, last_signal:u64, last_activity:u64,
    /// The newest evidence: its rank, when it came and the turn it named.
    authority:(u8,u64), authority_turn:Option<String>,
    /// The turn that the open request named.
    asked_turn:Option<String>, reveal_at:Option<u64>, alive:Option<bool>, gone_at:Option<u64>,
    // Only projected into the snapshot. Never a pending alert or a ledger event.
    claude_dialog:Option<(NeedsYouReason,u64)>,
    // Wall time of the answer, monotonic deadline to show an unchanged file again.
    claude_hold:Option<(u64,u64)>,
    registry_busy:bool, codex_open:bool, turn_started:Option<u64>, error_pending:bool,
    limit:Option<EventLimit>, waiting_at:Option<u64>, waiting_earned:bool,
    confirmed_at:u64, restored:bool, placeholder:bool,
    // Only the latest request is visible. Older OpenCode prompts can still be open.
    opencode_pending:Vec<OpenRequest>,
    /// The turn counts as over only because the agent was silent for 90 s: when that turn started. A long command
    /// or a long thought is silent too, so the next sign of life opens the turn again.
    silent_turn:Option<u64>,
    /// The end of that turn was only inferred, so the real one can still come. Also when its start is unknown.
    end_inferred:bool,
    /// A tool started although the turn had ended.
    went_on:bool,
    /// Its end is known, and only the failure it ended with brought it back.
    over:bool,
    /// Source time (wall ms) of the newest evidence that raised or confirmed the current alert. A rebuild
    /// observation that is not newer than this cannot answer it (review r1 H3).
    alert_at:u64,
    /// Wall time at which this instance was counted as a main session, so a later reconciliation into a child can
    /// take the count back (r1 H6).
    main_session_at:Option<u64>,
}
impl Instance {
    fn state(&mut self,state:S,wall:u64,mono:u64,confidence:Confidence) {
        if self.view.state!=state {self.view.since=wall.max(self.view.started_at); self.state_at=mono;}
        self.view.state=state; self.view.confidence=confidence;
        if state!=S::NeedsYou {self.opencode_pending.clear();self.view.reason=None;self.view.request_id=None;self.waiting_at=None;self.restored=false;}
        if state!=S::Working {self.view.activity=None;}
        if state!=S::Limited {self.view.limited_until=None;self.limit=None;}
        if state!=S::Idle {self.silent_turn=None;self.end_inferred=false;}
        self.went_on=false;
    }
    fn deadline(&self,child_waiting:bool)->Option<(u64,Option<S>)> {
        let mut deadlines=Vec::new();
        // Helpers run inside the process of their main session: when that is gone, a waiting helper is gone too.
        if let Some(gone)=self.gone_at {if !child_waiting||self.view.parent.is_none() {deadlines.push((gone.max(self.last_signal)+60000,None));}}
        match self.view.state {
            S::Working=> {
                if self.codex_open {deadlines.push((self.last_activity+1200000,Some(S::Unknown)));}
                else if !self.registry_busy {deadlines.push((self.last_activity+90000,Some(S::YourTurn)));}
                // The registry still claims a turn, no process was ever seen and a helper below waits for the
                // user: without a clock-only exit this resident would show working for ever. Unknown, never a
                // removal: remove() takes the waiting helper and its question with it.
                else if self.alive!=Some(true)&&child_waiting {deadlines.push((self.last_activity+1200000,Some(S::Unknown)));}
            }
            S::YourTurn|S::Error=>deadlines.push((self.state_at+600000,Some(S::Idle))),
            _=>{}
        }
        // Pending alerts need positive evidence that the session disappeared.
        // A limited state of another tool needs a good signal, never a clock-only recovery.
        // A quiet session whose child still waits (or is limited) is not removed either: remove() takes every
        // child with it, also one in needs_you, and its alert would be lost (review: a waiting Codex subagent
        // disappeared after 30 minutes of a silent main session).
        if !matches!(self.view.state,S::NeedsYou|S::Limited) {
            if self.alive==Some(true) {if self.view.state!=S::Idle {deadlines.push((self.last_signal+QUIET,Some(S::Idle)));}}
            else if !child_waiting&&self.claude_dialog.is_none() {deadlines.push((self.last_signal+QUIET,None));}
        }
        // OpenCode repeats a live limit wait. When that repeat stops, the wait is not known to be live.
        if self.view.state==S::Limited&&self.view.tool==Tool::Opencode {deadlines.push((self.last_activity+180000,Some(S::Unknown)));}
        // Nobody can go on in a session that is over, so its limit is only news.
        if self.view.state==S::Limited&&self.over&&!child_waiting {deadlines.push((self.last_signal+QUIET,None));}
        deadlines.into_iter().min_by_key(|x|x.0)
    }
}
fn rank(e:&AgentEvent)->u8 {
    match e.source {EventSource::Hook|EventSource::Plugin if e.confidence==Confidence::Exact=>4,
        EventSource::Registry|EventSource::Poll=>3,EventSource::Log|EventSource::Hook|EventSource::Plugin=>2,EventSource::Process=>1}
}
/// A turn that Codex itself records as failed, with the id of the turn.
fn is_codex_failure(e:&AgentEvent)->bool {
    e.agent==Tool::Codex&&e.source==EventSource::Log&&e.turn_id.is_some()&&matches!(e.kind,E::Error|E::LimitHit)
}
fn notice(kind:M,t:u64,i:Option<&Instance>)->Moment {
    Moment{schema_version:Version,kind,t,order:None,agent:i.map(|i|i.view.id.clone()),tool:i.map(|i|i.view.tool),reason:None,
        turn_ms:None,provider:None,structure:None,stage:None,milestone:None,request_id:None}
}
/// What has been seen of one connector's hooks (see DECISIONS.md, INT-1).
#[derive(Default)]
struct Evidence {
    /// Wall time of the hook event that proved delivery; `Some` means verified.
    verified_at:Option<u64>,
    /// A hook event has arrived at some point (so the hooks exist), verified or not.
    hooked:bool,
    last_hook:Option<u64>,
    /// Log or registry turn starts (monotonic ms) still waiting for a hook event within the grace period.
    candidates:Vec<u64>,
    /// Turn starts seen in logs or the registry that no hook event matched, since the last hook event.
    misses:u8,
}
fn valid_id(s:&str)->bool {s.len()==32&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
/// Tools the product cannot raise alerts for in this version, whatever adapters exist.
fn alerts_unsupported(tool:Tool)->bool {matches!(tool,Tool::Antigravity|Tool::Gemini|Tool::Cursor|Tool::Aider|Tool::Other)}
/// Stored Codex relationship overrides. A string is the original standalone record.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum CodexRelationship {
    Standalone(String),
    Attached { instance: String, parent: String },
}
impl CodexRelationship {
    fn instance(&self)->&str {
        match self {Self::Standalone(id)=>id,Self::Attached{instance,..}=>instance}
    }
}

pub struct Collector {
    clock:Arc<dyn Clock>, instances:BTreeMap<String,Instance>, connectors:BTreeMap<(Tool,String),ToolStatus>,
    usage:UsageStore, ledger:LedgerStore, ordinals:BTreeMap<Tool,u16>,
    completed:BTreeMap<(String,String,String),u64>, answered:BTreeMap<(String,String,String),u64>,
    /// Turn keys whose terminal failure was already shown, so a replay counts once even after the
    /// Error or Limited state has faded to Idle. Kept apart from `completed`: a Stop-hook end of the
    /// same turn must not block the first real failure that supersedes it.
    failed:BTreeMap<(String,String,String),u64>,
    /// Instances whose end is known (monotonic and wall time). A late event of a child must not put a finished parent
    /// back as a placeholder, and neither must the last lines of its own log bring an instance back. True when it
    /// ended with its failure shown.
    ended:BTreeMap<String,(u64,u64,bool)>,
    /// Instances that left the list only because they were silent, in the middle of a turn: when they left, when the
    /// turn began and its id. The turn can still go on and end.
    silent:BTreeMap<String,(u64,u64,Option<String>)>,
    resumed_sessions:VecDeque<CodexRelationship>,
    last_accounted:u64,last_wall:u64,last_snapshot:Option<u64>,dirty:bool,quick:u32,invalid:u64,rejected:u64,
    usage_stale:Vec<bool>,usage_runouts:Vec<UsageRunout>,
    /// What the installer last reported for each tool (`set_hooks`), also before the connector exists.
    told:BTreeMap<Tool,HooksStatus>,
    evidence:BTreeMap<(Tool,String),Evidence>,
    /// The tools that have an adapter; `None` while unknown (the plain stdin collector).
    adapters:Option<BTreeSet<Tool>>,
    /// Connectors whose status was set by hand with `set_coverage`; coverage is not derived for these.
    manual:BTreeSet<(Tool,String)>,last_order:Cell<u64>,
}
impl Collector {
    pub fn new(clock:Arc<dyn Clock>,seed:u32)->Self {Self::with_calendar(clock,seed,Arc::new(LocalCalendar))}
    pub fn with_calendar(clock:Arc<dyn Clock>,seed:u32,calendar:Arc<dyn Calendar>)->Self {
        let now=clock.now_ms(); let mono=clock.monotonic_ms();
        Self {clock,instances:BTreeMap::new(),connectors:BTreeMap::new(),usage:UsageStore::default(),ledger:LedgerStore::new(seed,now,calendar),ordinals:BTreeMap::new(),completed:BTreeMap::new(),answered:BTreeMap::new(),failed:BTreeMap::new(),ended:BTreeMap::new(),silent:BTreeMap::new(),resumed_sessions:VecDeque::new(),last_accounted:mono,last_wall:now,last_snapshot:None,dirty:true,quick:0,invalid:0,rejected:0,usage_stale:Vec::new(),usage_runouts:Vec::new(),told:BTreeMap::new(),evidence:BTreeMap::new(),adapters:None,manual:BTreeSet::new(),last_order:Cell::new(0)}
    }
    fn validate(&mut self,e:&AgentEvent)->Result<(),CoreError> {
        if e.validate().is_err() || e.parent.as_ref()==Some(&e.instance)
            || e.usage.as_ref().is_some_and(|u|u.observed_at>self.clock.now_ms()) {self.invalid+=1;return Err(CoreError::InvalidEvent);}
        if let Some(i)=self.instances.get(&e.instance) {
            if i.view.tool!=e.agent || i.view.root_id!=e.root_id {return Err(CoreError::IdentityConflict);}
        }
        Ok(())
    }
    fn ensure(&mut self,e:&AgentEvent,wall:u64,mono:u64,placeholder:bool)->Result<(),CoreError> {
        if self.instances.contains_key(&e.instance) {return Ok(());}
        if self.instances.len()>=MAX_INSTANCES {return Err(CoreError::Capacity);}
        if !self.add_connector(e.agent,&e.root_id) {return Err(CoreError::Capacity);}
        let ordinal=self.ordinals.entry(e.agent).or_default();
        *ordinal=(*ordinal+1).min(999);
        if self.instances.values().any(|i|i.view.tool==e.agent&&i.view.ordinal==*ordinal) {
            *ordinal=(1..=999).find(|o|!self.instances.values().any(|i|i.view.tool==e.agent&&i.view.ordinal==*o)).ok_or(CoreError::Capacity)?;
        }
        let starting=matches!(e.kind,E::SessionStart|E::ProcessUp)&&!placeholder;
        self.instances.insert(e.instance.clone(),Instance {
            view:SnapshotAgent{id:e.instance.clone(),tool:e.agent,host:e.host,ordinal:*ordinal,parent:e.parent.clone(),root_id:e.root_id.clone(),account_id:e.account_id.clone(),session_id:e.session_id.clone(),turn_id:e.turn_id.clone(),request_id:None,state:if starting{S::Starting}else{S::Unknown},reason:None,activity:None,confidence:e.confidence,since:wall,started_at:wall,limited_until:None,project_label:None},
            claude_dialog:None,claude_hold:None,
            opencode_pending:Vec::new(),
            state_at:mono,last_signal:mono,last_activity:mono,authority:(0,mono),authority_turn:None,asked_turn:None,reveal_at:starting.then_some(mono+2000),alive:None,gone_at:None,registry_busy:false,codex_open:false,turn_started:None,error_pending:false,limit:None,waiting_at:None,waiting_earned:false,confirmed_at:wall,restored:false,placeholder,alert_at:wall,main_session_at:None,silent_turn:None,end_inferred:false,went_on:false,over:false,
        }); self.ended.remove(&e.instance); self.dirty=true;
        if let Some((_,start,turn))=self.silent.remove(&e.instance) {
            // A new turn or session starts afresh.
            if !matches!(e.kind,E::TurnStart|E::SessionStart) {
                // When another turn speaks, the silent one is over and only the start of this one was missed.
                let i=self.instances.get_mut(&e.instance).unwrap();
                let other=turn.is_some()&&i.view.turn_id.is_some()&&turn!=i.view.turn_id;
                i.turn_started=Some(if other{mono}else{start});i.view.turn_id=i.view.turn_id.take().or(turn);
            }
        }
        Ok(())
    }
    /// Makes sure the connector exists (at most 16); false when there is no room.
    fn add_connector(&mut self,tool:Tool,root_id:&str)->bool {
        let key=(tool,root_id.to_string());
        if self.connectors.contains_key(&key) {return true;}
        if self.connectors.len()>=MAX_ENTRIES {return false;}
        self.connectors.insert(key,ToolStatus{tool,root_id:root_id.to_string(),presence:Presence::Present,hooks:HooksStatus::Missing,coverage:Coverage::Degraded,coverage_reason:Some(CoverageReason::HooksMissing)});
        self.refresh_coverage();self.dirty=true;true
    }
    /// The coverage of one connector, derived from what has been observed (the rules are in DECISIONS.md, INT-1):
    /// no adapter or no alert support is unsupported; a hook event that arrived is verified; anything else is degraded.
    fn derive_coverage(&self,key:&(Tool,String))->(HooksStatus,Coverage,Option<CoverageReason>) {
        let tool=key.0;
        if alerts_unsupported(tool) {return (HooksStatus::Unsupported,Coverage::Unsupported,Some(CoverageReason::NoPermissionEvent));}
        if self.adapters.as_ref().is_some_and(|a|!a.contains(&tool)) {return (HooksStatus::Unsupported,Coverage::Unsupported,Some(CoverageReason::Other));}
        let told=self.told.get(&tool).copied();
        if told==Some(HooksStatus::Unsupported) {return (HooksStatus::Unsupported,Coverage::Unsupported,Some(CoverageReason::Other));}
        let ev=self.evidence.get(key);
        let gone=told==Some(HooksStatus::Missing);
        if !gone&&ev.is_some_and(|e|e.verified_at.is_some()) {return (HooksStatus::Installed,Coverage::Verified,None);}
        let hooks=told.unwrap_or(if ev.is_some_and(|e|e.hooked) {HooksStatus::Installed}else{HooksStatus::Missing});
        let failed=ev.is_some_and(|e|e.misses>=MISS_LIMIT);
        let reason=match hooks {
            HooksStatus::Missing=>CoverageReason::HooksMissing,
            HooksStatus::PendingReview=>CoverageReason::HooksPendingReview,
            HooksStatus::Installed=>if failed {CoverageReason::RoundTripFailed}else{CoverageReason::RoundTripPending},
            HooksStatus::Unsupported=>CoverageReason::Other,
        };
        (hooks,Coverage::Degraded,Some(reason))
    }
    fn refresh_coverage(&mut self) {
        let keys:Vec<_>=self.connectors.keys().filter(|k|!self.manual.contains(*k)).cloned().collect();
        for key in keys {
            let (hooks,coverage,reason)=self.derive_coverage(&key);
            let status=self.connectors.get_mut(&key).unwrap();
            if (status.hooks,status.coverage,status.coverage_reason)!=(hooks,coverage,reason) {
                status.hooks=hooks;status.coverage=coverage;status.coverage_reason=reason;self.dirty=true;
            }
        }
    }
    /// A hook event arrived through the receiver and the router for this connector: the round trip is proven.
    fn hook_arrived(&mut self,tool:Tool,root_id:&str,mono:u64,wall:u64) {
        // The installer says the entries are gone: an event can only come from a session that predates the
        // disconnect, so it proves nothing about the hooks as they are now.
        if matches!(self.told.get(&tool),Some(HooksStatus::Missing|HooksStatus::Unsupported))||alerts_unsupported(tool) {return;}
        let ev=self.evidence.entry((tool,root_id.to_string())).or_default();
        ev.hooked=true;ev.last_hook=Some(mono);ev.candidates.clear();ev.misses=0;
        if ev.verified_at.is_none() {ev.verified_at=Some(wall);self.ledger.hooks_connected(wall);}
        self.refresh_coverage();
    }
    /// A turn start seen through a log or the registry. A hook event for the same turn normally arrives within
    /// moments; one that does not is a miss.
    fn log_turn(&mut self,tool:Tool,root_id:&str,mono:u64) {
        let ev=self.evidence.entry((tool,root_id.to_string())).or_default();
        if ev.last_hook.is_some_and(|h|mono.saturating_sub(h)<=HOOK_GRACE_MS) {return;}
        if ev.candidates.len()>=8 {ev.candidates.remove(0);ev.misses=ev.misses.saturating_add(1);}
        ev.candidates.push(mono);
        if ev.misses>=MISS_LIMIT {ev.verified_at=None;self.refresh_coverage();}
    }
    fn expire_candidates(&mut self,now:u64) {
        let mut changed=false;
        for ev in self.evidence.values_mut() {
            let before=ev.candidates.len();
            ev.candidates.retain(|c|now.saturating_sub(*c)<=HOOK_GRACE_MS);
            let expired=before-ev.candidates.len();
            if expired>0 {
                ev.misses=ev.misses.saturating_add(expired.min(255) as u8);
                if ev.misses>=MISS_LIMIT {ev.verified_at=None;}
                changed=true;
            }
        }
        if changed {self.refresh_coverage();}
    }
    /// Lists the main session of a helper that is not known yet, unless it has ended. The helper's own event is what
    /// counts, so the last free place stays for the helper.
    fn place_parent(&mut self,e:&AgentEvent,wall:u64,mono:u64)->Result<(),CoreError> {
        let Some(parent)=e.parent.as_ref() else {return Ok(())};
        if self.instances.contains_key(parent)||self.ended.contains_key(parent) {return Ok(());}
        if self.instances.len()+usize::from(!self.instances.contains_key(&e.instance))>=MAX_INSTANCES {return Ok(());}
        let mut p=e.clone();p.instance=parent.clone();p.parent=None;p.kind=E::Heartbeat;p.request_id=None;
        // The turn is the helper's own, not one of the main session.
        p.turn_id=None;
        self.ensure(&p,wall,mono,true)
    }
    /// A child first seen through its own hooks (Codex sends them before its rollout names the parent) was created as
    /// a main session. The first event that carries its parent reconciles it: the parent is adopted, the turn id
    /// hashed in the provisional scope is dropped and the main-session count is taken back (review r1 H6). Only
    /// none to some: a known parent never changes, and an adoption that would make a cycle is ignored.
    fn adopt_parent(&mut self,e:&AgentEvent,wall:u64,mono:u64)->Result<(),CoreError> {
        let Some(parent)=e.parent.as_ref() else {return Ok(())};
        if !self.instances.get(&e.instance).is_some_and(|i|i.view.parent.is_none()) {return Ok(());}
        let mut up=Some(parent.clone());
        for _ in 0..64 {
            let Some(id)=up else {break};
            if id==e.instance {return Ok(());}
            up=self.instances.get(&id).and_then(|i|i.view.parent.clone());
        }
        self.place_parent(e,wall,mono)?;
        let i=self.instances.get_mut(&e.instance).unwrap();
        i.view.parent=Some(parent.clone());i.view.turn_id=None;
        if e.session_id.is_some() {i.view.session_id=e.session_id.clone();}
        if let Some(at)=i.main_session_at.take() {self.ledger.uncount(e.agent,at,Counter::Sessions);}
        self.dirty=true;Ok(())
    }

    fn reconcile_resume(&mut self,e:&mut AgentEvent,wall:u64,live:bool) {
        if e.agent!=Tool::Codex {return;}
        let previous=self.resumed_sessions.iter().find(|record|record.instance()==e.instance);
        let mut update=None;
        if e.detail.as_ref().is_some_and(|d|d.resumed) {
            update=Some(CodexRelationship::Standalone(e.instance.clone()));
        } else if previous.is_some() {
            if let Some(parent)=e.detail.as_ref().and_then(|d|d.codex_parent_hook.as_ref()) {
                let mut ancestor=Some(parent.as_str());
                let mut steps=0;
                while let Some(id)=ancestor {
                    if id==e.instance||steps==64 {break;}
                    ancestor=self.instances.get(id).and_then(|i|i.view.parent.as_deref());
                    steps+=1;
                }
                if ancestor.is_none() {
                    update=Some(CodexRelationship::Attached{instance:e.instance.clone(),parent:parent.clone()});
                }
            }
        }
        if let Some(record)=update.filter(|record|previous!=Some(record)) {
            self.resumed_sessions.retain(|old|old.instance()!=e.instance);
            if self.resumed_sessions.len()==MAX_RESUMED_SESSIONS {self.resumed_sessions.pop_front();}
            self.resumed_sessions.push_back(record);
        }
        match self.resumed_sessions.iter().find(|record|record.instance()==e.instance) {
            Some(CodexRelationship::Attached{parent,..})=>{
                e.parent=Some(parent.clone());e.session_id=e.parent.clone();
                if let Some(i)=self.instances.get_mut(&e.instance) {
                    if i.view.parent.as_ref()!=Some(parent) {
                        i.view.parent=None;
                        // A completed standalone period was real, unlike a provisional main inferred before its rollout.
                        i.main_session_at=None;
                    }
                }
            }
            Some(CodexRelationship::Standalone(_))=>{
                e.parent=None;e.session_id=Some(e.instance.clone());
                if let Some(i)=self.instances.get_mut(&e.instance) {
                    let was_child=i.view.parent.is_some()||i.view.session_id.as_ref().is_some_and(|id|id!=&e.instance);
                    i.view.parent=None;i.view.session_id=e.session_id.clone();
                    if live&&was_child&&i.main_session_at.is_none() {
                        self.ledger.count(e.agent,wall,Counter::Sessions);i.main_session_at=Some(wall);i.placeholder=false;
                    }
                    self.dirty|=was_child;
                }
            }
            None=>{}
        }
    }
    /// Somebody below `id` (the way `remove` goes down, so also a child of a child) still waits for an answer or
    /// is limited.
    fn child_waiting(&self,id:&str)->bool {self.child_in(id,&[S::NeedsYou,S::Limited])}
    fn child_in(&self,id:&str,states:&[S])->bool {
        self.instances.iter().filter(|(cid,i)|*cid!=id&&states.contains(&i.view.state)).any(|(_,i)| {
            // A restored alert of a subagent knows its session, not its parent.
            if i.restored&&i.view.session_id.as_deref()==Some(id) {return true;}
            let mut up=i.view.parent.as_deref();
            for _ in 0..64 {
                match up {
                    Some(parent) if parent==id=>return true,
                    Some(parent)=>up=self.instances.get(parent).and_then(|p|p.view.parent.as_deref()),
                    None=>return false,
                }
            }
            false
        })
    }
    fn remove(&mut self,id:&str) {self.remove_tree(id,self.instances.get(id).is_none_or(|i|i.view.parent.is_none()),true);}
    fn remove_process_session(&mut self,id:&str) {
        let had_row=self.instances.contains_key(id);
        let children:Vec<_>=self.instances.iter().filter_map(|(child,i)|{
            let explicit=i.view.parent.as_deref()==Some(id);
            let same_session=had_row&&i.restored&&i.view.id!=id&&i.view.session_id.as_deref()==Some(id);
            (explicit||same_session).then_some((child.clone(),explicit))
        }).collect();
        let gone=self.instances.remove(id);
        let failed=gone.as_ref().is_some_and(|i|matches!(i.view.state,S::Error|S::Limited));
        self.ended.insert(id.to_string(),(self.clock.monotonic_ms(),self.clock.now_ms(),failed));
        self.silent.remove(id);
        let above=gone.map(|i|i.view.parent);
        for (child,explicit) in children {
            if explicit {
                if let Some(above)=&above {
                    if let Some(i)=self.instances.get_mut(&child) {i.view.parent=above.clone();}
                }
            } else {
                self.remove_tree(&child,false,true);
            }
        }
        self.dirty=true;
    }
    /// `all`: a main session takes every helper below it along, also one that waits, because they run in its process.
    /// `ended`: the end is known. Silence is no proof of an end.
    fn remove_tree(&mut self,id:&str,all:bool,ended:bool) {
        // The question lives with the helper that waits for the person: it outlives the end of a helper above it and
        // then belongs to the next one up. A restored child of the same session does not outlive that session.
        let children:Vec<_>=self.instances.iter().filter_map(|(child,i)|{
            let explicit=i.view.parent.as_deref()==Some(id);
            // A restored alert of a subagent knows its session, not its parent.
            let same_session=i.restored&&i.view.id!=id&&i.view.session_id.as_deref()==Some(id);
            (explicit||same_session).then_some((child.clone(),explicit))
        }).collect();
        let gone=self.instances.remove(id);
        if ended {
            let failed=gone.as_ref().is_some_and(|i|matches!(i.view.state,S::Error|S::Limited));
            self.ended.insert(id.to_string(),(self.clock.monotonic_ms(),self.clock.now_ms(),failed));
        }
        self.silent.remove(id);
        if let Some((i,start)) = gone.as_ref().filter(|_|!ended).and_then(|i|i.turn_started.or(i.silent_turn).map(|start|(i,start))) {
            self.silent.insert(id.to_string(),(self.clock.monotonic_ms(),start,i.view.turn_id.clone()));
        }
        let above=gone.and_then(|i|i.view.parent);
        for (child,explicit) in children {
            let waits=self.instances.get(&child).is_some_and(|i|matches!(i.view.state,S::NeedsYou|S::Limited))||self.child_waiting(&child);
            if explicit&&waits&&!all {self.instances.get_mut(&child).unwrap().view.parent=above.clone();}
            else {self.remove_tree(&child,all,ended);}
        }
        self.dirty=true;
    }
    fn advance(&mut self) {
        let now=self.clock.monotonic_ms();let wall=self.clock.now_ms();
        loop {
            let due=self.instances.iter().filter_map(|(id,i)|i.deadline(self.child_waiting(id)).map(|(t,s)|(t,id.clone(),s))).filter(|(t,_,_)|*t<=now).min_by_key(|(t,_,_)|*t);
            let boundary=due.as_ref().map_or(now,|(t,_,_)|(*t).max(self.last_accounted));
            if boundary>self.last_accounted {
                let working:BTreeSet<_>=self.instances.values().filter(|i|i.view.state==S::Working&&i.view.parent.is_none()&&!i.placeholder).map(|i|i.view.tool).collect();
                let start=if wall>=self.last_wall && wall-self.last_wall==now-self.last_accounted {self.last_wall}else{wall.saturating_sub(now-self.last_accounted)};
                if !working.is_empty() {self.ledger.work_union(start,boundary-self.last_accounted);}
                for tool in working {self.ledger.work(tool,start,boundary-self.last_accounted);}
                self.last_wall=start+(boundary-self.last_accounted);self.last_accounted=boundary;
            }
            if let Some((at,id,state))=due {
                if let Some(state)=state {let i=self.instances.get_mut(&id).unwrap();let in_turn=i.view.state==S::Working&&state!=S::Unknown;let silent=if in_turn {i.turn_started}else{i.silent_turn};let inferred=in_turn||state==S::Idle&&i.end_inferred;i.state(state,wall.saturating_sub(now.saturating_sub(at)),at,Confidence::Inferred);i.codex_open=false;i.registry_busy=false;if state!=S::Unknown{i.turn_started=None;}i.silent_turn=silent;i.end_inferred=inferred;self.dirty=true;}
                else {let i=&self.instances[&id];let (all,ended)=(i.view.parent.is_none(),i.gone_at.is_some()||i.over);self.remove_tree(&id,all,ended);}
            }else{break;}
        }
        self.last_accounted=now;self.last_wall=wall;
        self.expire_candidates(now);
        let stale:Vec<_>=self.usage.snapshot(wall).iter().map(|u|u.stale).collect();
        if stale!=self.usage_stale {self.usage_stale=stale;self.dirty=true;}
        let runouts=self.usage.runouts_at(wall,now);
        if runouts!=self.usage_runouts {self.usage_runouts=runouts;self.dirty=true;}
        for i in self.instances.values_mut() {
            if i.reveal_at.is_some_and(|t|t<=now){i.reveal_at=None;self.dirty=true;}
            if i.claude_hold.is_some_and(|(_,until)|until<=now) {
                i.claude_hold=None;
                self.dirty|=i.claude_dialog.is_some();
            }
        }
        // Bounded privacy-safe dedup memory, retained for a full day.
        self.completed.retain(|_,t|now.saturating_sub(*t)<86400000);
        self.answered.retain(|_,t|now.saturating_sub(*t)<86400000);
        self.failed.retain(|_,t|now.saturating_sub(*t)<86400000);
        self.ended.retain(|_,(t,_,_)|now.saturating_sub(*t)<86400000);
        self.silent.retain(|_,(t,_,_)|now.saturating_sub(*t)<86400000);
        while self.silent.len()>4096 {let key=self.silent.iter().min_by_key(|(_,(t,_,_))|*t).unwrap().0.clone();self.silent.remove(&key);}
        while self.ended.len()>4096 {let key=self.ended.iter().min_by_key(|(_,(t,_,_))|*t).unwrap().0.clone();self.ended.remove(&key);}
    }
    /// Producer order that survives a wall-clock rollback. The monotonic milliseconds keep it tied to
    /// this collector process; the low bits make copies in the same millisecond strictly ordered too.
    fn next_order(&self)->u64 {
        let base=self.clock.monotonic_ms().saturating_mul(1024);
        let next=base.max(self.last_order.get().saturating_add(1));
        self.last_order.set(next);next
    }
    pub fn ingest(&mut self,mut e:AgentEvent)->Result<Vec<CollectorOutput>,CoreError> {
        self.validate(&e)?;self.advance();let wall=self.clock.now_ms();let mono=self.clock.monotonic_ms();e.t=wall;
        if claude_dialog::observation(&e) {
            let moments=self.observe_dialog(&e,wall,mono)?;
            if !moments.is_empty() {self.hold_dialog(&e.instance,wall,mono);}
            return Ok(self.emit(moments));
        }
        if e.kind==E::UsageSample {
            let sample=e.usage.clone().unwrap();
            let previous=self.usage.snapshot(wall).into_iter().find(|u|u.provider==sample.provider&&u.window==sample.window&&u.account_id==e.account_id&&u.root_id==e.root_id);
            let mut moments=Vec::new();
            if self.usage.insert_scoped_clock(sample.clone(),e.account_id.clone(),e.root_id.clone(),wall,mono) {
                self.dirty=true;
                let mut reset=false;
                if sample.used_pct<100.0&&wall.saturating_sub(sample.observed_at)<=FRESH {
                    for i in self.instances.values_mut() {
                        let matching=i.view.state==S::Limited&&i.view.root_id==e.root_id&&i.view.account_id==e.account_id
                            &&i.limit.as_ref().is_some_and(|l|l.provider==sample.provider&&l.resets_at.map_or(true,|at|sample.observed_at>=at)
                                &&matches!((l.window,sample.window),(busyholm_contracts::common::LimitWindow::FiveHour,busyholm_contracts::common::Window::FiveHour)|(busyholm_contracts::common::LimitWindow::Weekly,busyholm_contracts::common::Window::Weekly)));
                        if matching {i.state(S::Idle,wall,mono,Confidence::Exact);i.last_signal=mono;reset=true;}
                    }
                    if reset||previous.is_some_and(|old|sample.resets_at>old.resets_at&&sample.observed_at>=old.resets_at) {
                        let mut m=notice(if sample.window==busyholm_contracts::common::Window::Weekly {M::WeeklyReset}else{M::LimitReset},wall,None);m.provider=Some(sample.provider);moments.push(m);
                    }
                }
            }
            return Ok(self.emit(moments));
        }
        let new=!self.instances.contains_key(&e.instance);
        // A leftover of a session that was never shown, or a process that goes after its session ended. Only a helper
        // can be left, when the list had no place for its main session.
        if new&&matches!(e.kind,E::SessionEnd|E::ProcessDown)&&matches!(e.source,EventSource::Registry|EventSource::Process) {
            let opencode_process_end=e.agent==Tool::Opencode&&e.kind==E::SessionEnd&&e.source==EventSource::Process;
            if opencode_process_end {self.remove_process_session(&e.instance);}
            else if e.kind==E::SessionEnd&&self.instances.values().any(|i|i.view.parent.as_deref()==Some(e.instance.as_str())) {self.remove(&e.instance);}
            return Ok(self.emit(Vec::new()));
        }
        // An OpenCode answer is only a close for a resident the collector already knows. After a
        // session deletion, and after any loss of the ask, the answer itself is no reason to create
        // a personless Unknown resident. Remembering a keyed answer still stops a late copy of its ask.
        if new&&e.agent==Tool::Opencode&&e.source==EventSource::Plugin&&e.kind==E::Answered {
            if let Some(r)=e.request_id.as_ref() {self.answered.insert((e.root_id.clone(),e.instance.clone(),r.clone()),mono);}
            self.rejected+=1;return Ok(self.emit(Vec::new()));
        }
        // The log is read up to a second after the hook that ended a session or a helper (a new file up to five seconds),
        // and Codex writes the end of a turn after its Stop hook. Only a turn that began later brings the agent back, or
        // the failure it ended with: often nothing but the log tells of that (`codex exec` at a limit is gone at once).
        let late_failure=new&&e.source==EventSource::Log&&matches!(e.kind,E::Error|E::LimitHit)
            &&self.ended.get(&e.instance).is_some_and(|(_,_,failed)|!failed)&&e.et.is_none_or(|at|wall.saturating_sub(at)<=600000)
            &&!e.turn_id.as_ref().is_some_and(|t|self.failed.contains_key(&(e.root_id.clone(),e.instance.clone(),t.clone())));
        // When the clock was set back since, the end was earlier by as much.
        let ended_at=self.ended.get(&e.instance).map(|(t,end,_)|(*end).min(wall.saturating_sub(mono.saturating_sub(*t))));
        if new&&e.source==EventSource::Log&&!late_failure&&ended_at.is_some_and(|end|e.kind!=E::TurnStart||e.et.is_some_and(|at|at<=end)) {
            self.rejected+=1;return Ok(self.emit(Vec::new()));
        }
        // A keyed OpenCode ask that only arrives after its answer is stale too: it must not
        // create the resident that the answer was not allowed to create.
        if new&&e.agent==Tool::Opencode&&e.source==EventSource::Plugin&&matches!(e.kind,E::NeedsPermission|E::NeedsAnswer)
            &&e.request_id.as_ref().is_some_and(|r|self.answered.contains_key(&(e.root_id.clone(),e.instance.clone(),r.clone()))) {
            self.rejected+=1;return Ok(self.emit(Vec::new()));
        }
        // Not known and not ended: Busyholm was started in the middle of its turn.
        let unseen=new&&!self.ended.contains_key(&e.instance);
        if e.agent==Tool::Opencode&&e.parent.as_ref().is_some_and(|p|!self.instances.contains_key(p)&&self.ended.contains_key(p)) {e.parent=None;}
        self.reconcile_resume(&mut e,wall,true);
        self.place_parent(&e,wall,mono)?;
        self.ensure(&e,wall,mono,false)?;
        // Before any dedup or authority rejection: identity metadata is never "stale" (r1 H6).
        self.adopt_parent(&e,wall,mono)?;
        // Evidence about the connector's hooks, taken before any dedup rejection (a duplicate still proves delivery).
        // Usage samples returned above: the statusline wrap proves the wrap, not the alert hooks.
        match e.source {
            EventSource::Hook|EventSource::Plugin=>self.hook_arrived(e.agent,&e.root_id,mono,wall),
            EventSource::Log|EventSource::Registry|EventSource::Poll if e.kind==E::TurnStart=>self.log_turn(e.agent,&e.root_id,mono),
            _=>{}
        }
        let turn_key=e.turn_id.as_ref().map(|t|(e.root_id.clone(),e.instance.clone(),t.clone()));
        let codex_failure=is_codex_failure(&e);
        if turn_key.as_ref().is_some_and(|k|self.completed.contains_key(k))&&matches!(e.kind,E::TurnStart|E::TurnEnd|E::TurnInterrupted) {self.rejected+=1;return Ok(self.emit(Vec::new()));}
        // The same terminal failure (same session, same turn) shows and counts once, also after the
        // first Error or Limited state has faded to Idle.
        if codex_failure&&turn_key.as_ref().is_some_and(|k|self.failed.contains_key(k)) {self.rejected+=1;return Ok(self.emit(Vec::new()));}
        let request_key=e.request_id.as_ref().map(|r|(e.root_id.clone(),e.instance.clone(),r.clone()));
        if request_key.as_ref().is_some_and(|k|self.answered.contains_key(k))&&matches!(e.kind,E::NeedsPermission|E::NeedsAnswer|E::Answered|E::ToolEnd) {self.rejected+=1;return Ok(self.emit(Vec::new()));}
        let mut moments=Vec::new();
        // A session started before a disconnect still has the hooks loaded; they no longer raise alerts.
        let hooks_gone=matches!(self.told.get(&e.agent),Some(HooksStatus::Missing|HooksStatus::Unsupported));
        // A hook inside a subagent is also activity of its main session, which sends nothing while it waits for
        // the child (review: a Codex main session showed "unknown" while its subagent worked). The parent's own
        // state and alert are not touched.
        if matches!(e.source,EventSource::Hook|EventSource::Plugin) {
            if let Some(parent)=&e.parent {
                if let Some(p)=self.instances.get_mut(parent) {p.last_signal=mono;p.last_activity=mono;}
            }
        }
        let helper_waits=self.child_in(&e.instance,&[S::NeedsYou]);
        if e.agent==Tool::Claude&&e.source==EventSource::Hook
            &&e.detail.as_ref().and_then(|d|d.notification)==Some(Notification::PermissionPrompt) {
            if let Some((reason,_))=self.instances[&e.instance].claude_dialog {
                // Claude also calls the reminder of a question a permission. It carries no helper id.
                if helper_waits {return Ok(self.emit(moments));}
                if reason==NeedsYouReason::Question {e.kind=E::NeedsAnswer;}
            }
        }
        let i=self.instances.get_mut(&e.instance).unwrap();
        i.last_signal=mono;
        if late_failure {i.over=true;}else if matches!(e.kind,E::SessionStart|E::TurnStart|E::ProcessUp) {i.over=false;}
        if e.kind==E::ProcessUp {i.alive=Some(true);i.gone_at=None;}
        if e.kind==E::ProcessDown {i.alive=Some(false);i.gone_at=Some(mono);self.dirty=true;return Ok(self.emit(moments));}
        if e.source==EventSource::Registry {
            // An answer is the change from waiting to busy.
            if matches!(e.kind,E::TurnStart|E::Answered) {i.registry_busy=true;}
            if matches!(e.kind,E::TurnEnd|E::TurnInterrupted|E::SessionEnd) {i.registry_busy=false;}
        }
        // No hook says that an alert was answered (one comes when the allowed command ends) or that its turn was
        // stopped. The registry says it once, so an answer that is newer than the alert counts right away.
        let closes_alert=i.view.state==S::NeedsYou&&e.source==EventSource::Registry
            &&matches!(e.kind,E::Answered|E::TurnInterrupted)&&e.et.is_some_and(|at|at>i.alert_at);
        // A limit from before this resident came: an old session that goes on while the limit still holds. It was announced
        // then, or the person saw it in the terminal, so it is shown and neither rings nor counts. Once a turn began, the
        // answer to that tells.
        if e.kind==E::LimitHit&&e.source==EventSource::Log&&e.et.is_some_and(|at|at<i.view.started_at&&wall.saturating_sub(at)>600000) {
            if !matches!(i.view.state,S::Starting|S::Unknown)||i.turn_started.is_some() {self.rejected+=1;return Ok(self.emit(moments));}
            i.state(S::Limited,wall,mono,e.confidence);i.view.limited_until=e.limit.as_ref().and_then(|l|l.resets_at);i.limit=e.limit;
            if let Some(key)=turn_key {self.completed.insert(key.clone(),mono);self.failed.insert(key,mono);}
            self.dirty=true;return Ok(self.emit(moments));
        }
        // Codex reports the terminal failure in the rollout, even immediately after a prompt
        // hook. Only a matching turn may override fresh hooks. A copied older turn cannot,
        // and neither can it turn a quiet newer YourTurn or Idle into Error. The rejection applies in
        // every state whose current turn id is known: a hashed turn id carries no order, so a failure
        // of another turn is indistinguishable from a copied older one, also in Idle, Error and
        // Limited. A real new failure is still shown when it names the current turn or no turn is
        // known yet.
        let same_turn=e.turn_id.is_some()&&e.turn_id==i.view.turn_id;
        // The watcher can catch up after the hook priority window, and a prompt hook itself can be
        // posted late or twice. A start of the very same Codex turn cannot be a new prompt answering
        // its request, whether it comes from the rollout or from a hook.
        if e.agent==Tool::Codex&&e.kind==E::TurnStart&&i.view.state==S::NeedsYou&&e.turn_id.is_some()&&(same_turn||i.asked_turn==e.turn_id) {
            self.rejected+=1;return Ok(self.emit(moments));
        }
        // The plugin of OpenCode posts concurrently. A start from before the request came is a late post, no answer to it.
        if e.agent==Tool::Opencode&&e.source==EventSource::Plugin&&e.kind==E::TurnStart&&i.view.state==S::NeedsYou&&e.et.is_some_and(|at|at<=i.alert_at) {
            self.rejected+=1;return Ok(self.emit(moments));
        }
        if codex_failure&&i.view.turn_id.is_some()&&!same_turn {
            self.rejected+=1;return Ok(self.emit(moments));
        }
        // A rollout function_call_output for the exact call id closes a question a hook opened; the
        // durable log record must not be rejected behind the hook's fresh authority (review Q1). The Codex
        // decoder gives a turn id to an exact log answer only when a CommandExecution item says declined.
        // That answer is just as durable, but only for the turn that asked: a copy of another turn answers nothing.
        let exact_log_answer=i.view.state==S::NeedsYou&&e.source==EventSource::Log&&e.kind==E::Answered&&e.request_id.is_some();
        let declined_command=exact_log_answer&&e.agent==Tool::Codex&&e.turn_id.is_some();
        let decline_turn_matches=e.turn_id.is_some()&&i.asked_turn.is_some()&&e.turn_id==i.asked_turn;
        if declined_command&&!decline_turn_matches {self.rejected+=1;return Ok(self.emit(moments));}
        let log_answers=exact_log_answer;
        // The hook of a limit names neither its window nor its end, the transcript does, and it is read moments later.
        if i.view.state==S::Limited&&e.kind==E::LimitHit&&i.limit.as_ref().is_some_and(|l|l.resets_at.is_none())&&e.limit.as_ref().is_some_and(|l|l.resets_at.is_some()) {
            i.view.limited_until=e.limit.as_ref().and_then(|l|l.resets_at);i.limit=e.limit;self.dirty=true;return Ok(self.emit(moments));
        }
        // The hook that tells of a new Codex helper says nothing about its turn, which begins in the same moment.
        let first_turn=e.agent==Tool::Codex&&e.kind==E::TurnStart&&i.view.state==S::Starting;
        // No hook says that the turn of a Codex helper was stopped. The rollout says it once, maybe right after a hook.
        // A hook of the next turn can be there before that line is read. It is newer, so the line must not undo it.
        let stopped=e.agent==Tool::Codex&&e.source==EventSource::Log&&e.kind==E::TurnInterrupted&&same_turn&&i.authority_turn==e.turn_id
            &&(i.view.state!=S::NeedsYou||i.asked_turn==e.turn_id);
        let codex_log_end=e.agent==Tool::Codex&&e.source==EventSource::Log&&e.kind==E::TurnEnd&&same_turn;
        if rank(&e)<i.authority.0&&mono.saturating_sub(i.authority.1)<FRESH&&e.kind!=E::SessionEnd&&!first_turn&&!closes_alert&&!(codex_failure&&same_turn)&&!log_answers&&!stopped&&!codex_log_end {
            self.rejected+=1;return Ok(self.emit(moments));
        }
        if codex_failure {
            if let Some(key)=turn_key.clone() {
                // The failure shows at once; a finished-turn credit a Stop hook gave earlier stays.
                self.completed.insert(key.clone(),mono);
                self.failed.insert(key,mono);
            }
        }
        // A log Answered for an exact call id is remembered even before any question opens, so a later
        // opening hook for the same id is dropped (review: the failed output can arrive before the hook).
        // OpenCode posts concurrently and retries an ask independently of its reply.
        if e.kind==E::Answered&&(e.source==EventSource::Log||e.agent==Tool::Opencode&&e.source==EventSource::Plugin) {
            if let Some(k)=&request_key {self.answered.insert(k.clone(),mono);}
        }
        if !matches!(e.source,EventSource::Process) {i.last_activity=mono;}
        i.authority=(rank(&e),mono);i.authority_turn=e.turn_id.clone();i.view.host=e.host;
        if e.account_id.is_some(){i.view.account_id=e.account_id.clone();}
        if e.session_id.is_some(){i.view.session_id=e.session_id.clone();}
        let main=i.view.parent.is_none();
        let idle_notification=e.detail.as_ref().is_some_and(|d|d.notification==Some(Notification::IdlePrompt));
        let waiting_session=(e.agent==Tool::Claude&&i.view.state==S::NeedsYou)
            .then(||i.view.session_id.clone().unwrap_or_else(||e.instance.clone()));
        let answering=i.view.state==S::NeedsYou&&matches!(e.kind,E::Answered|E::ToolEnd|E::TurnStart);
        // A tool result answers a keyed request only with the same id: an idless one may be a parallel tool's (r1
        // H4c, at the collector boundary for every adapter). An unkeyed alert, a new prompt or an inferred answer
        // without an id still close it. A plugin answer that cannot name its request still takes one open
        // request off the session: the agent keeps waiting while another stays open, and the last answer ends the wait.
        let matched_request=i.view.request_id.is_none()||e.request_id==i.view.request_id||matches_restored_codex_question(i,&e)||(e.request_id.is_none()&&e.kind!=E::ToolEnd);
        if answering&&e.agent==Tool::Opencode&&e.source==EventSource::Plugin&&e.kind==E::Answered {
            if let Some(id)=&e.request_id {
                i.opencode_pending.retain(|other|other.request_id.as_str()!=id.as_str());
            }
            if matched_request {
                if let Some(request)=i.opencode_pending.pop() {
                    // It already rang when it opened. Keep the agent waiting silently, with its own age.
                    i.view.request_id=Some(request.request_id);i.view.reason=Some(request.reason);
                    i.view.since=request.since.min(wall);i.view.started_at=i.view.started_at.min(request.since);
                    i.confirmed_at=request.last_confirmed_at;i.alert_at=request.last_confirmed_at;
                    self.dirty=true;return Ok(self.emit(moments));
                }
            }
        }
        if answering&&matched_request {
            let mut m=notice(M::Answered,wall,Some(i));m.request_id=i.view.request_id.clone().or(e.request_id.clone());
            if i.waiting_earned&&i.waiting_at.is_some_and(|at|mono.saturating_sub(at)<=60000) {self.quick=self.quick.saturating_add(1);}
            if let Some(r)=i.view.request_id.as_ref().or(e.request_id.as_ref()) {self.answered.insert((e.root_id.clone(),e.instance.clone(),r.clone()),mono);}
            i.state(S::Working,wall,mono,e.confidence);moments.push(m);
            // The turn that asked goes on. Nothing else may say so: a helper of Codex has no prompt hook, and a
            // restart forgets the turn of a saved alert. It must not look finished when it is quiet after the answer.
            // Only when the answer names the turn that is known. It can be a late result of an older turn, and the
            // known turn can be an older one whose end was missed. Then the silence of 90 s still ends this one.
            if e.agent==Tool::Codex&&e.kind!=E::TurnStart&&same_turn {i.codex_open=true;i.turn_started.get_or_insert(mono);}
        }else if answering&&!matched_request {self.rejected+=1;return Ok(self.emit(moments));}
        // Review r1 M1: a prompt after a limit hit is an attempt (the same limit may still apply), so it keeps the
        // agent limited. The limit ends on the first sign the model answered that attempt: tool activity, a
        // question, a permission request or a finished turn (or, as before, a fresh good usage sample).
        let answered_retry=match e.kind {
            E::Heartbeat=>!idle_notification&&e.source!=EventSource::Process,
            E::ToolEnd|E::Answered|E::NeedsPermission|E::NeedsAnswer|E::TurnEnd=>true,
            // The wait of OpenCode is a part of its turn, so stopping the turn ends it.
            E::TurnInterrupted=>e.agent==Tool::Opencode,
            _=>false,
        };
        if i.view.state==S::Limited&&i.turn_started.is_some()&&answered_retry {
            let mut m=notice(M::LimitReset,wall,None);m.provider=i.limit.as_ref().map(|l|l.provider);if m.provider.is_some(){moments.push(m);}
            i.state(S::Working,wall,mono,e.confidence);
        }
        // The turn goes on after all: any hook of a tool after a silence, or a request that a hook tells about (another
        // program's Stop hook can send the agent on without a new prompt). A notification may be a late copy, so a
        // heartbeat that carries one does not reopen the turn either (review: auth_success reopened a silent turn).
        // While a helper waits, a notification without a helper's id is about that helper's request.
        let asks=matches!(e.kind,E::NeedsPermission|E::NeedsAnswer);
        if matches!(i.view.state,S::YourTurn|S::Idle)&&matches!(e.source,EventSource::Hook|EventSource::Plugin)&&e.confidence==Confidence::Exact
            &&(i.silent_turn.is_some()&&(asks||e.kind==E::ToolEnd||e.kind==E::Heartbeat&&e.detail.as_ref().map_or(true,|d|d.notification.is_none()))
                ||asks&&(i.went_on||e.detail.as_ref().map_or(true,|d|d.notification.is_none())||!helper_waits&&mono.saturating_sub(i.state_at)>=NETWORK_NOTIFICATION_MS)) {
            let started=i.silent_turn.unwrap_or(mono);
            i.state(S::Working,wall,mono,e.confidence);i.turn_started=Some(started);
            // Its real end comes with the same turn id as the stop that was blocked. When the hook of the prompt was
            // missing, only the request knows that id. The request is synchronous evidence of that turn, so it is
            // also how a background wake whose prompt hook was missed gets its own id here.
            if e.turn_id.is_some() {i.view.turn_id=e.turn_id.clone();}
            for t in [&i.view.turn_id,&e.turn_id].into_iter().flatten() {self.completed.remove(&(e.root_id.clone(),e.instance.clone(),t.clone()));}
        }
        // A tool that starts after the end of the turn: a Stop that another hook blocked. The state stays until there
        // is more, but a request that only a notification tells about (network access) is no late copy then.
        if i.view.state==S::YourTurn&&e.kind==E::Heartbeat&&matches!(e.source,EventSource::Hook|EventSource::Plugin)
            &&e.detail.as_ref().map_or(true,|d|d.notification.is_none()) {i.went_on=true;}
        match e.kind {
            E::SessionStart|E::ProcessUp=> {
                if new&&main {self.ledger.count(e.agent,wall,Counter::Sessions);i.main_session_at=Some(wall);}
                if !new&&i.placeholder {i.placeholder=false;if main{self.ledger.count(e.agent,wall,Counter::Sessions);i.main_session_at=Some(wall);}}
            }
            E::TurnStart if i.view.state==S::Limited=> {
                // A retry: remember the turn, stay limited until the model answers it (above).
                if i.turn_started.is_none()||e.turn_id.as_ref().is_some_and(|t|Some(t)!=i.view.turn_id.as_ref()){i.turn_started=Some(mono);}
                i.view.turn_id=e.turn_id.clone().or(i.view.turn_id.clone());
                i.codex_open=e.agent==Tool::Codex;i.placeholder=false;
            }
            E::TurnStart=> {
                if i.error_pending {moments.push(notice(M::Recovered,wall,Some(i)));if main{self.ledger.count(e.agent,wall,Counter::Recovered);}i.error_pending=false;}
                if i.turn_started.is_none()||e.turn_id.as_ref().is_some_and(|t|Some(t)!=i.view.turn_id.as_ref()){i.turn_started=Some(mono);}
                i.view.turn_id=e.turn_id.clone().or(i.view.turn_id.clone());
                i.codex_open=e.agent==Tool::Codex;i.placeholder=false;
                i.state(S::Working,wall,mono,e.confidence);
            }
            E::Heartbeat=> {
                if !idle_notification&&!matches!(i.view.state,S::NeedsYou|S::Error|S::Limited)
                    &&(i.view.state!=S::YourTurn||e.agent==Tool::Antigravity) {
                    i.state(S::Working,wall,mono,e.confidence);i.turn_started.get_or_insert(mono);
                }
                if i.view.state==S::Working {i.view.activity=e.detail.as_ref().and_then(|d|d.activity).or(i.view.activity);}
            }
            E::NeedsPermission|E::NeedsAnswer=> {
                if matches!(e.source,EventSource::Hook|EventSource::Plugin)&&e.confidence==Confidence::Exact&&!hooks_gone
                    && (matches!(i.view.state,S::Working|S::Starting|S::Unknown|S::NeedsYou)) {
                    // The first thing to name a helper's turn can be the request itself.
                    if e.agent==Tool::Codex&&i.view.turn_id.is_none() {i.view.turn_id=e.turn_id.clone();}
                    let reason=if e.kind==E::NeedsPermission{NeedsYouReason::Permission}else{NeedsYouReason::Question};
                    let same=i.view.state==S::NeedsYou&&i.view.request_id==e.request_id;
                    // Claude's reminder names every request a permission and carries no call id. When an
                    // alert is already open it can be the copy of that request, so it must not replace what
                    // was saved. That holds only where the wait was already told. One found at the start in
                    // the session file was shown without a sound, so its reminder must make it exact, which
                    // is what rings. A request with no open alert still goes through as new below.
                    let weak_copy=e.request_id.is_none()&&i.view.state==S::NeedsYou&&(i.restored||i.view.confidence==Confidence::Exact)
                        &&matches!(e.detail.as_ref().and_then(|d|d.notification),Some(Notification::PermissionPrompt|Notification::ElicitationDialog|Notification::ElicitationUrlDialog|Notification::AgentNeedsInput));
                    let same=same||weak_copy;
                    if !same {
                        if e.agent==Tool::Opencode&&e.source==EventSource::Plugin&&i.view.state==S::NeedsYou {
                            if let (Some(next),Some(current),Some(reason))=(&e.request_id,&i.view.request_id,i.view.reason) {
                                if i.opencode_pending.iter().any(|open|open.request_id.as_str()==next.as_str()) {return Ok(self.emit(moments));}
                                // Bound live request memory like the hook adapters in waits.rs.
                                if i.opencode_pending.len()==63 {i.opencode_pending.remove(0);}
                                i.opencode_pending.push(OpenRequest{agent:e.instance.clone(),request_id:current.clone(),reason,since:i.view.since,last_confirmed_at:i.confirmed_at});
                            }
                        }
                        // After a clock rollback the session must still start no later than this request.
                        i.view.started_at=i.view.started_at.min(wall);
                        i.state(S::NeedsYou,wall,mono,e.confidence);i.view.since=wall;i.state_at=mono;i.waiting_at=Some(mono);i.waiting_earned=true;if main{self.ledger.count(e.agent,wall,Counter::NeedsYou);}let mut m=notice(M::NeedsYou,wall,Some(i));m.reason=Some(reason);m.request_id=e.request_id.clone();moments.push(m);}
                    if !same||i.view.reason.is_none() {i.view.reason=Some(reason);}
                    if !weak_copy {i.view.request_id=e.request_id.clone();i.alert_at=wall;i.restored=false;i.view.confidence=e.confidence;}
                    i.asked_turn=e.turn_id.clone();i.confirmed_at=wall;
                }
            }
            E::Answered|E::ToolEnd=> {
                // An open turn moved to Unknown by a hooks disconnect (it may have been blocked) resumes on its result.
                if i.view.state==S::Unknown&&(i.turn_started.is_some()||unseen&&e.source==EventSource::Hook) {i.turn_started.get_or_insert(mono);i.state(S::Working,wall,mono,e.confidence);}
                if i.view.state==S::Working {i.view.activity=e.detail.as_ref().and_then(|d|d.activity).or(i.view.activity);}
            }
            E::TurnInterrupted if i.view.state==S::Limited=> {i.turn_started=None;i.codex_open=false;}
            E::TurnEnd|E::TurnInterrupted=> {
                // A turn whose 90 s of silence was inferred as finished may still end for real later (a long tool).
                // After another ten minutes the inferred state fades to Idle. Both remember that the end was
                // inferred, until it comes, so a second copy of it counts nothing.
                let late_end=matches!(i.view.state,S::YourTurn|S::Idle)&&i.end_inferred
                    &&i.view.confidence==Confidence::Inferred&&e.kind==E::TurnEnd&&!i.codex_open;
                if late_end&&(e.turn_id.is_none()||i.view.turn_id.is_none()||e.turn_id==i.view.turn_id) {i.view.state=S::Working;i.turn_started=i.turn_started.or(i.silent_turn);}
                // Codex sends start, prompt and stop of its first turn in one moment when its hooks have just been trusted,
                // and the stop can come first. It names its turn, so that turn is over, and its late start opens nothing.
                // The same crossing happens when a chat that was exited is resumed: a copy of a stop that already
                // counted is rejected above, so the stop of a turn that is not finished yet is real news here too.
                let stop_first=new&&e.agent==Tool::Codex&&e.source==EventSource::Hook&&e.turn_id.is_some();
                // In a resumed chat the next Stop can cross with its prompt too. The chat is already at
                // rest, so a stop that names another turn is that turn's end even though nothing of it was shown.
                let resumed_stop_first=e.agent==Tool::Codex&&e.source==EventSource::Hook&&e.turn_id.is_some()
                    &&matches!(i.view.state,S::YourTurn|S::Idle)&&e.turn_id!=i.view.turn_id;
                if matches!(i.view.state,S::Working|S::NeedsYou|S::Starting)||(i.view.state==S::Unknown&&(i.turn_started.is_some()||stop_first))||resumed_stop_first {
                    // The request this turn was waiting on is over with it; a late copy must not raise it again.
                    if e.turn_id.is_some()&&i.view.turn_id.is_some()&&e.turn_id!=i.view.turn_id&&!resumed_stop_first {self.rejected+=1;return Ok(self.emit(moments));}
                    if i.view.state==S::NeedsYou {if let Some(r)=i.view.request_id.as_ref() {self.answered.insert((e.root_id.clone(),e.instance.clone(),r.clone()),mono);}}
                    if let Some(key)=turn_key {self.completed.insert(key,mono);}
                    if e.kind==E::TurnEnd {let mut m=notice(M::TurnEnd,wall,Some(i));m.turn_ms=i.turn_started.map(|start|mono.saturating_sub(start).min(604800000) as u32);moments.push(m);self.ledger.count(e.agent,wall,if main{Counter::Turns}else{Counter::SubagentTurns});}
                    else if main{self.ledger.count(e.agent,wall,Counter::Interrupted);}
                    i.codex_open=false;i.registry_busy=false;i.turn_started=None;i.state(S::YourTurn,wall,mono,e.confidence);
                }
            }
            E::Error=> {
                if i.view.state!=S::Error {moments.push(notice(M::Error,wall,Some(i)));if main{self.ledger.count(e.agent,wall,Counter::Errors);}}
                i.error_pending=true;i.turn_started=None;i.codex_open=false;i.registry_busy=false;i.state(S::Error,wall,mono,e.confidence);
            }
            E::LimitHit if e.agent==Tool::Opencode&&i.view.state==S::NeedsYou&&!i.restored=> {self.rejected+=1;}
            E::LimitHit=> {
                if i.view.state!=S::Limited {let mut m=notice(M::LimitHit,wall,Some(i));m.provider=e.limit.as_ref().map(|l|l.provider);if m.provider.is_some(){moments.push(m);}if main{self.ledger.count(e.agent,wall,Counter::LimitHits);}}
                i.state(S::Limited,wall,mono,e.confidence);i.view.limited_until=e.limit.as_ref().and_then(|l|l.resets_at);i.limit=e.limit.clone();i.codex_open=false;i.registry_busy=false;
                // OpenCode waits for its limit in the middle of the turn and then goes on by itself.
                if e.agent==Tool::Opencode {i.turn_started.get_or_insert(mono);}else{i.turn_started=None;}
            }
            E::SessionEnd=> {
                if e.agent==Tool::Opencode&&e.source==EventSource::Process {self.remove_process_session(&e.instance);}
                else {self.remove(&e.instance);}
            }
            E::ProcessDown|E::UsageSample=>{}
        }
        if let Some(session)=waiting_session {
            if self.instances.get(&e.instance).is_none_or(|i|i.view.state!=S::NeedsYou) {
                self.hold_dialog(&session,wall,mono);
            }
        }
        self.dirty=true;
        while self.completed.len()>4096 {let key=self.completed.iter().min_by_key(|(_,t)|*t).unwrap().0.clone();self.completed.remove(&key);}
        while self.failed.len()>4096 {let key=self.failed.iter().min_by_key(|(_,t)|*t).unwrap().0.clone();self.failed.remove(&key);}
        Ok(self.emit(moments))
    }
    fn emit(&mut self,moments:Vec<Moment>)->Vec<CollectorOutput> {
        // A keyed reply may have taken an early return while another request was visible.
        while self.answered.len()>4096 {let key=self.answered.iter().min_by_key(|(_,t)|*t).unwrap().0.clone();self.answered.remove(&key);}
        let mut output=Vec::new();let mono=self.clock.monotonic_ms();
        for mut m in moments {
            m.order=Some(self.next_order());
            output.push(CollectorOutput::Moment(m));
        }
        if self.dirty&&self.last_snapshot.map_or(true,|last|mono.saturating_sub(last)>=250) {
            output.push(CollectorOutput::Snapshot(self.snapshot()));
            output.push(CollectorOutput::Runouts(self.usage.runouts_at(self.clock.now_ms(),mono)));
            self.last_snapshot=Some(mono);self.dirty=false;
        }
        output
    }
    pub fn tick(&mut self)->Vec<CollectorOutput> {self.advance();self.emit(Vec::new())}
    pub fn snapshot(&self)->Snapshot {
        let now=self.clock.now_ms();let mono=self.clock.monotonic_ms();
        let mut agents:Vec<_>=self.instances.values().map(|i|{
            let mut a=i.view.clone();if i.reveal_at.is_some_and(|at|mono<at)&&matches!(a.state,S::Working|S::YourTurn|S::Idle){a.state=S::Starting;a.since=a.started_at;a.reason=None;a.activity=None;}
            if let Some((reason,since))=i.claude_dialog.filter(|_|i.claude_hold.is_none_or(|(_,until)|mono>=until)) {
                if a.state!=S::NeedsYou&&!self.child_in(&a.id,&[S::NeedsYou])
                    &&self.connectors.get(&(a.tool,a.root_id.clone())).is_some_and(|c|c.hooks==HooksStatus::Installed) {
                    a.state=S::NeedsYou;a.reason=Some(reason);a.since=since.max(a.started_at);
                    a.confidence=Confidence::Inferred;a.activity=None;a.limited_until=None;
                }
            }
            a
        }).collect();agents.sort_by_key(|a|(a.tool,a.ordinal));
        let needs:Vec<_>=agents.iter().filter(|a|a.state==S::NeedsYou).collect();
        let attention=Attention{needs_you:needs.len() as u8,oldest_since:needs.iter().map(|a|a.since).min()};
        let tools=self.connectors.values().map(|t|{let mut t=t.clone();t.presence=if agents.iter().any(|a|a.tool==t.tool&&a.root_id==t.root_id){Presence::Present}else{Presence::Offline};t}).collect();
        Snapshot{schema_version:Version,t:now,order:Some(self.next_order()),demo:false,agents,tools,limits:self.usage.snapshot(now),attention}
    }
    pub fn rebuild(&mut self,events:Vec<AgentEvent>)->Result<Vec<CollectorOutput>,CoreError> {
        for e in &events {self.validate(e)?;}
        let wall=self.clock.now_ms();let mono=self.clock.monotonic_ms();
        let alive:BTreeSet<_>=events.iter().filter(|e|e.kind==E::ProcessUp).map(|e|e.instance.clone()).collect();
        // The lines of a Codex log are in the order they happened, also when the clock was set back between them.
        let mut latest=BTreeMap::new();
        // A file observation describes what is open now, regardless of transcript timestamps.
        let (dialogs,events):(Vec<_>,Vec<_>)=events.into_iter().partition(claude_dialog::observation);
        let mut ordered:Vec<_>=events.into_iter().map(|e|{
            let mut at=e.et.unwrap_or(e.t);
            if e.agent==Tool::Codex&&e.source==EventSource::Log {
                // A time that is still to come is wrong. It must not pull the lines after it along.
                let last=latest.entry(e.instance.clone()).or_insert(0);
                at=if at>wall {*last}else{at.max(*last)};*last=at;
            }
            ((at,rank(&e)),e)
        }).collect();
        ordered.sort_by_key(|(key,_)|*key);
        let mut started=BTreeSet::new();let mut unsure=BTreeSet::new();
        for (_,mut e) in ordered {
            if e.kind==E::UsageSample {self.usage.insert_scoped_clock(e.usage.unwrap(),e.account_id,e.root_id,wall,mono);continue;}
            if e.kind==E::ProcessUp&&self.instances.contains_key(&e.instance) {self.instances.get_mut(&e.instance).unwrap().alive=Some(true);continue;}
            if e.kind==E::SessionEnd&&!self.instances.contains_key(&e.instance) {self.remove(&e.instance);continue;}
            self.reconcile_resume(&mut e,wall,false);
            self.place_parent(&e,wall,mono)?;
            self.ensure(&e,wall,mono,false)?;
            self.adopt_parent(&e,wall,mono)?;let i=self.instances.get_mut(&e.instance).unwrap();
            // The current turn and its failures, as the live path keeps them: a copy of an old failure must not show or
            // count again after a restart. A normal end is not remembered here: a Stop hook that was blocked looks the
            // same, and the real end of that turn has to get through.
            // A long rollout is read from its middle. While no start was seen, what else names a turn tells the current one.
            // A late result of the turn before looks the same: with two names no turn is known, so the real end and the
            // real failure still get through.
            if e.turn_id.is_some() {
                if e.kind==E::TurnStart {i.view.turn_id=e.turn_id.clone();started.insert(e.instance.clone());}
                else if e.agent==Tool::Codex&&!is_codex_failure(&e)&&!started.contains(&e.instance)&&!unsure.contains(&e.instance) {
                    if i.view.turn_id.is_some()&&i.view.turn_id!=e.turn_id {i.view.turn_id=None;unsure.insert(e.instance.clone());}
                    else {i.view.turn_id=e.turn_id.clone();}
                }
            }
            if is_codex_failure(&e) {
                let key=(e.root_id.clone(),e.instance.clone(),e.turn_id.clone().unwrap());
                self.completed.insert(key.clone(),mono);self.failed.insert(key,mono);
            }
            let at=e.et.unwrap_or(e.t);
            // An alert (restored from disk or raised earlier) stays until newer, relevant evidence closes it: an
            // observation from before it, or a tool result for another request, says nothing about it (r1 H3).
            if i.view.state==S::NeedsYou {
                let other_request=i.view.request_id.is_some()&&e.request_id!=i.view.request_id&&!matches_restored_codex_question(i,&e)
                    &&(e.kind==E::ToolEnd||(e.kind==E::Answered&&e.request_id.is_some()));
                if at<=i.alert_at||other_request {continue;}
            }
            if e.agent==Tool::Opencode&&e.kind==E::LimitHit&&i.view.state==S::NeedsYou {continue;}
            // A limit holds until its reset, however old its line is. A prompt before then does not end it (r1 M1).
            let holds=|limit:Option<&EventLimit>|limit.and_then(|l|l.resets_at).is_some_and(|reset|reset>wall);
            let limited=e.kind==E::LimitHit&&holds(e.limit.as_ref())||e.kind==E::TurnStart&&i.view.state==S::Limited&&holds(i.limit.as_ref());
            let stale=wall.saturating_sub(at)>600000&&!limited;
            i.alive=alive.contains(&e.instance).then_some(true);i.reveal_at=None;
            // The registry says what is true now, however long ago it changed, and Codex writes down every end of a turn.
            // So the later lines of the same turn leave it open, and a long command after the restart is not its end.
            let goes_on=matches!(e.kind,E::TurnStart|E::Heartbeat|E::ToolEnd|E::Answered);
            let busy=goes_on&&(i.registry_busy||e.kind==E::TurnStart&&e.source==EventSource::Registry);
            if stale {
                i.state(if i.alive==Some(true){S::Idle}else{S::Unknown},wall,mono,Confidence::Inferred);
                // Shown as before, but its next sign of life opens the turn again, and its end counts.
                i.registry_busy=busy;
                if goes_on&&(busy||e.agent==Tool::Codex) {if i.view.state==S::Idle {i.silent_turn=Some(mono);i.end_inferred=true;}else{i.turn_started=Some(mono);}}
                continue;
            }
            // A retry after a limit hit is not proof the limit ended (r1 M1).
            if i.view.state==S::Limited&&e.kind==E::TurnStart {i.turn_started=Some(mono);continue;}
            let state=match e.kind {E::TurnStart|E::Heartbeat|E::ToolEnd=>S::Working,E::TurnEnd|E::TurnInterrupted=>S::YourTurn,E::Error=>S::Error,E::LimitHit=>S::Limited,E::NeedsPermission|E::NeedsAnswer=>S::NeedsYou,E::SessionStart|E::ProcessUp=>S::Starting,E::Answered=>S::Working,E::SessionEnd|E::ProcessDown=>{self.remove(&e.instance);continue;},E::UsageSample=>unreachable!()};
            i.state(state,wall,mono,e.confidence);i.registry_busy=busy;i.codex_open=e.agent==Tool::Codex&&goes_on;i.error_pending=state==S::Error;i.turn_started=(state==S::Working).then_some(mono);i.confirmed_at=wall;
            if state==S::NeedsYou {i.view.reason=Some(if e.kind==E::NeedsPermission{NeedsYouReason::Permission}else{NeedsYouReason::Question});i.view.request_id=e.request_id;i.waiting_at=Some(mono);i.waiting_earned=false;i.alert_at=at.min(wall);}
            if state==S::Limited {i.view.limited_until=e.limit.as_ref().and_then(|l|l.resets_at);i.limit=e.limit;}
        }
        for e in dialogs {self.observe_dialog(&e,wall,mono)?;}
        self.dirty=true;Ok(self.emit(Vec::new()))
    }
    pub fn ledger(&self)->&Ledger {&self.ledger.value}
    /// Takes the counts of the history import, once: days before the first one counted here, and never today. They arrive
    /// today, or after the last counted day when the clock is behind it, so nothing that stands already is worked out
    /// again. False when nothing was taken.
    pub fn import_history(&mut self,mut days:LedgerDays)->bool {
        let today=self.ledger.day(self.clock.now_ms());let ledger=&mut self.ledger.value;
        let first=ledger.days.keys().next().filter(|d|**d<today).unwrap_or(&today).clone();
        days.retain(|day,_|*day<first);
        // Noon in UTC says the local day in every time zone; the hour itself is nobody's business.
        // A clock can be behind a day that is already counted. Do not write the import into that past:
        // future counts would then have grown up without materials that suddenly appear behind them.
        let last_counted=ledger.days.keys().next_back().cloned().unwrap_or_else(||ledger.founded_day.clone());
        let last_known=last_counted.max(ledger.founded_day.clone());
        let after=last_known.parse::<jiff::civil::Date>().ok().and_then(|d|d.checked_add(1.day()).ok()).map(|d|d.to_string());
        let import_day=if today<last_known {after} else {Some(today)};
        let noon=import_day.and_then(|day|day.parse::<jiff::civil::Date>().ok().and_then(|d|d.at(12,0,0,0).to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()).map(|z|z.timestamp().as_millisecond() as u64));
        let (Some(imported_at),None,false)=(noon,&ledger.backfill,days.is_empty()) else {return false;};
        let before=ledger.clone();ledger.backfill=Some(Backfill{imported_at,days});
        if ledger.validate().is_err() {*ledger=before;return false;}
        true
    }
    pub fn load_ledger(&mut self,ledger:Ledger)->Result<(),CoreError> {ledger.validate().map_err(|_|CoreError::InvalidEvent)?;self.ledger.value=ledger;Ok(())}
    pub fn quick_answers(&self)->u32 {self.quick}
    pub fn diagnostics(&self)->serde_json::Value {serde_json::json!({"invalid_events":self.invalid,"rejected_events":self.rejected})}
    /// What the installer knows about the hooks of a tool (from its manifest). Also remembered before the
    /// tool's first event. `Missing` and `Unsupported` end a verification (the entries are gone); the other
    /// statuses keep it, because a delivered hook event beats an inference from config files.
    pub fn set_hooks(&mut self,tool:Tool,status:HooksStatus) {
        let previous=self.told.insert(tool,status);
        if tool==Tool::Claude&&status==HooksStatus::Installed&&previous!=Some(status) {
            for i in self.instances.values_mut() {i.claude_hold=None;}
        }
        for ev in self.evidence.iter_mut().filter(|(k,_)|k.0==tool).map(|(_,e)|e) {
            if matches!(status,HooksStatus::Missing|HooksStatus::Unsupported) {ev.verified_at=None;ev.hooked=false;ev.last_hook=None;ev.candidates.clear();ev.misses=0;}
            else if status==HooksStatus::Installed&&previous!=Some(HooksStatus::Installed) {ev.candidates.clear();ev.misses=0;}
        }
        // Disconnecting ends this tool's open alerts with the hooks that raised them (the bell and flag stop). The agent
        // may still be blocked, so it is not working until new activity says so.
        if matches!(status,HooksStatus::Missing|HooksStatus::Unsupported) {
            let (wall,mono)=(self.clock.now_ms(),self.clock.monotonic_ms());
            for i in self.instances.values_mut().filter(|i|i.view.tool==tool&&i.view.state==S::NeedsYou) {i.state(S::Unknown,wall,mono,Confidence::Inferred);}
        }
        self.refresh_coverage();self.dirty=true;
    }
    pub fn set_coverage(&mut self,status:ToolStatus)->Result<(),CoreError> {
        let mut test=self.snapshot();test.tools=vec![status.clone()];test.validate().map_err(|_|CoreError::InvalidEvent)?;
        if self.connectors.len()>=16&&!self.connectors.contains_key(&(status.tool,status.root_id.clone())){return Err(CoreError::Capacity);}
        if status.coverage==Coverage::Verified {self.ledger.hooks_connected(self.clock.now_ms());}
        let key=(status.tool,status.root_id.clone());self.manual.insert(key.clone());
        self.connectors.insert(key,status);self.dirty=true;Ok(())
    }
    /// The tools that have an adapter (`AdapterRouter::registered`). A tool without one is `unsupported`.
    pub fn set_adapters(&mut self,tools:impl IntoIterator<Item=Tool>) {
        self.adapters=Some(tools.into_iter().collect());self.refresh_coverage();self.dirty=true;
    }
    /// What must survive a restart: the verified connectors (ids and times only).
    pub fn coverage_record(&self)->CoverageFile {
        let mut file=CoverageFile::empty();
        file.entries=self.evidence.iter().filter_map(|((tool,root),ev)|ev.verified_at.map(|verified_at|CoverageEntry{tool:*tool,root_id:root.clone(),verified_at})).collect();
        file
    }
    /// Loads the record written by `coverage_record`. A record from another OS is ignored; a malformed one is an error.
    pub fn restore_coverage(&mut self,file:CoverageFile)->Result<(),CoreError> {
        if file.schema_version!=1||file.entries.len()>MAX_ENTRIES {return Err(CoreError::InvalidEvent);}
        let mut seen=BTreeSet::new();
        for e in &file.entries {
            if !valid_id(&e.root_id)||!(946684800000..=4102444800000).contains(&e.verified_at)||!seen.insert((e.tool,e.root_id.clone())) {return Err(CoreError::InvalidEvent);}
        }
        if file.os!=std::env::consts::OS {return Ok(());}
        for e in file.entries {
            if alerts_unsupported(e.tool)||!self.add_connector(e.tool,&e.root_id) {continue;}
            let ev=self.evidence.entry((e.tool,e.root_id)).or_default();
            ev.verified_at=Some(e.verified_at);ev.hooked=true;
        }
        self.refresh_coverage();self.dirty=true;Ok(())
    }
    pub fn resumed_sessions(&self)->&VecDeque<CodexRelationship> {&self.resumed_sessions}
    pub fn restore_resumed_sessions(&mut self,ids:VecDeque<CodexRelationship>)->Result<(),CoreError> {
        let valid_id=|id:&str|id.len()==32&&id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b));
        let valid=ids.len()<=MAX_RESUMED_SESSIONS
            &&ids.iter().map(CodexRelationship::instance).collect::<BTreeSet<_>>().len()==ids.len()
            &&ids.iter().all(|record|valid_id(record.instance())&&match record {
                CodexRelationship::Standalone(_)=>true,
                CodexRelationship::Attached{instance,parent}=>parent!=instance&&valid_id(parent),
            });
        if !valid {return Err(CoreError::InvalidEvent);}
        self.resumed_sessions=ids;Ok(())
    }
    /// The write-generation time both persistence files share. After a clock rollback a confirmation can
    /// be later than now. It keeps its own time, so that nothing older can close the alert after a restart,
    /// and the file stays in order. This time is not part of the change comparison: rewriting is still
    /// driven by the records. A clock rollback can make it go backwards, so startup never trusts it alone.
    pub fn pending_saved_at(&self)->u64 {
        self.instances.values().filter(|i|i.view.state==S::NeedsYou).map(|i|i.confirmed_at).fold(self.clock.now_ms(),u64::max)
    }
    pub fn pending_alerts_at(&self,saved_at:u64)->PendingAlerts {
        let waiting=||self.instances.values().filter(|i|i.view.state==S::NeedsYou);
        PendingAlerts{schema_version:Version,privacy:Privacy::default(),saved_at,alerts:waiting().map(|i|PendingAlert{agent:i.view.id.clone(),tool:i.view.tool,host:i.view.host,root_id:i.view.root_id.clone(),account_id:i.view.account_id.clone(),session_id:i.view.session_id.clone(),request_id:i.view.request_id.clone(),reason:i.view.reason.unwrap(),since:i.view.since.min(i.confirmed_at),last_confirmed_at:i.confirmed_at}).collect()}
    }
    pub fn pending_alerts(&self)->PendingAlerts {
        self.pending_alerts_at(self.pending_saved_at())
    }
    /// The complete keyed-request picture for the private file: every keyed visible request plus the
    /// OpenCode prompts waiting behind it. The visible alert also stays in `pending_alerts` in the form
    /// older versions read.
    pub fn pending_open_at(&self,saved_at:u64)->PendingOpenRequests {
        let mut visible=Vec::new();
        let mut entries=Vec::new();
        for i in self.instances.values().filter(|i|i.view.state==S::NeedsYou) {
            if let (Some(request_id),Some(reason))=(&i.view.request_id,&i.view.reason) {
                visible.push(OpenRequest{agent:i.view.id.clone(),request_id:request_id.clone(),reason:reason.clone(),since:i.view.since.min(i.confirmed_at),last_confirmed_at:i.confirmed_at});
                entries.extend(i.opencode_pending.iter().cloned());
            }
        }
        PendingOpenRequests::new(saved_at,visible,entries)
    }
    pub fn pending_open(&self)->PendingOpenRequests {
        self.pending_open_at(self.pending_saved_at())
    }
    /// Restores the sidecar after `restore_pending`. Prompts whose visible alert was not restored
    /// (a file written by hand, or one part missing) are ignored; malformed ids reject the file.
    pub fn restore_open(&mut self,pending:PendingOpenRequests)->Result<(),CoreError> {
        pending.validate().map_err(|_|CoreError::InvalidEvent)?;
        for request in pending.entries {
            let Some(i)=self.instances.get_mut(&request.agent) else {continue};
            if i.view.state!=S::NeedsYou||i.view.request_id.as_ref()==Some(&request.request_id) {continue;}
            if i.opencode_pending.iter().any(|open|open.request_id==request.request_id) {continue;}
            if i.opencode_pending.len()<63 {i.opencode_pending.push(request);}
        }
        self.dirty=true;Ok(())
    }
    pub fn restore_pending(&mut self,pending:PendingAlerts)->Result<(),CoreError> {
        pending.validate().map_err(|_|CoreError::InvalidEvent)?;let wall=self.clock.now_ms();let mono=self.clock.monotonic_ms();
        for a in pending.alerts {
            // The wall clock may have been set back before or after the file was written (NTP, DST fixes): keep the alert,
            // and the time of its confirmation, which decides what is older than the alert.
            let mut a=a;a.since=a.since.min(a.last_confirmed_at).min(wall);
            let e=AgentEvent{v:Version,agent:a.tool,instance:a.agent.clone(),parent:None,root_id:a.root_id,account_id:a.account_id,session_id:a.session_id,turn_id:None,request_id:a.request_id,host:a.host,kind:E::NeedsPermission,source:EventSource::Hook,confidence:Confidence::Inferred,t:wall,et:None,detail:None,usage:None,limit:None,tokens_delta:None};
            self.ensure(&e,wall,mono,false)?;let i=self.instances.get_mut(&a.agent).unwrap();i.view.started_at=a.since;i.state(S::NeedsYou,a.since,mono,Confidence::Inferred);i.view.reason=Some(a.reason);i.view.request_id=e.request_id;i.restored=true;i.confirmed_at=a.last_confirmed_at;i.alert_at=a.last_confirmed_at;i.waiting_earned=false;
        }
        self.dirty=true;Ok(())
    }
    /// Sleep until the next actual deadline; idle collectors do not poll at 4 Hz.
    pub fn next_wake_ms(&self)->u64 {
        let mono=self.clock.monotonic_ms();let wall=self.clock.now_ms();let mut due=Vec::new();
        if self.dirty {due.push(self.last_snapshot.map_or(mono,|last|last+250));}
        for (id,i) in self.instances.iter(){
            if let Some((at,_))=i.deadline(self.child_waiting(id)){due.push(at);}
            if let Some(at)=i.reveal_at{due.push(at);}
            if let Some((_,until))=i.claude_hold{due.push(until);}
        }
        for ev in self.evidence.values() {for c in &ev.candidates {due.push(c+HOOK_GRACE_MS+1);}}
        if let Some(at)=self.usage.next_change_at(wall,mono){due.push(mono+at.saturating_sub(wall));}
        due.into_iter().min().map_or(30000,|at|at.saturating_sub(mono).min(30000))
    }
}
