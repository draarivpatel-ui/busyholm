//! What each agent waits for when several tool calls run at the same time.
//!
//! A `PermissionRequest` hook of Claude Code or Codex names the tool but not the call, so the collector cannot tell
//! whose request a tool result answers. An adapter passes its events through `Waits::observe`: a result that leaves
//! another request open goes on as activity (`heartbeat`), and the one that closes the last of several requests as
//! an `answered` without an id. With a single request a call that never gets a result (refused, or blocked before
//! it ran) still holds the alert: its later tool results go on as activity until the transcript, the registry or
//! the end of the turn says the call is over (see DECISIONS.md, "Several requests at once").
//!
//! Only salted ids and hashes of tool names are kept, and only until the turn is over.
use std::{collections::{HashMap,hash_map::DefaultHasher},hash::{Hash,Hasher}};
use busyholm_contracts::{AgentEvent,agent_event::{EventKind as E,EventSource},common::{Confidence,Tool as AgentTool}};

const MAX_TOOLS:usize=64;
const MAX_INSTANCES:usize=256;

/// The tool call a hook is about.
pub struct Call<'a> {pub name:Option<&'a str>,pub id:Option<String>}
struct Tool {id:String,name:Option<u64>,started:u64,ended:bool}
struct Ask {kind:E,id:Option<String>,name:Option<u64>,at:u64,turn:Option<String>}
#[derive(Default)]
struct Agent {tools:Vec<Tool>,asks:Vec<Ask>,several:bool,ended_before_start:Vec<String>}
#[derive(Default)]
pub struct Waits {
    agents:HashMap<String,Agent>,
    /// The agent sends nothing when a call was refused. A call that starts this long after a request and then ends
    /// shows that the agent went on.
    went_on_ms:Option<u64>,
    /// Request ids whose log Answered arrived before the opening hook (the failed output can come first).
    answered_ids:Vec<String>,
}
fn hash(name:Option<&str>)->Option<u64> {name.map(|n|{let mut h=DefaultHasher::new();n.hash(&mut h);h.finish()})}
impl Agent {
    fn start(&mut self,id:String,name:Option<u64>,mono:u64) {
        if self.tools.iter().any(|t|t.id==id)||self.ended_before_start.iter().any(|done|done==&id) {return;}
        if self.tools.len()>=MAX_TOOLS {let old=self.tools.iter().position(|t|t.ended).unwrap_or(0);self.tools.remove(old);}
        self.tools.push(Tool{id,name,started:mono,ended:false});
    }
    fn ask(&mut self,ask:Ask) {
        if self.asks.len()>=MAX_TOOLS||ask.id.is_some()&&self.asks.iter().any(|a|a.id==ask.id) {return;}
        self.asks.push(ask);self.several|=self.asks.len()>1;
    }
    /// Every open request names its turn, and the event names another one.
    fn is_of_other_turn(&self,e:&AgentEvent)->bool {
        e.agent==AgentTool::Codex&&e.turn_id.is_some()&&!self.asks.is_empty()&&self.asks.iter().all(|a|a.turn.is_some()&&a.turn!=e.turn_id)
    }
    /// One call ended (or was refused): drops the requests that can no longer be open.
    fn end(&mut self,id:Option<&String>,went_on_ms:Option<u64>) {
        if let Some(tool)=id.and_then(|id|self.tools.iter_mut().find(|t|&t.id==id)) {
            tool.ended=true;
            if went_on_ms.is_some_and(|ms|self.asks.iter().all(|a|tool.started>=a.at.saturating_add(ms))) {
                // Later work can imply a refused permission, but a parallel tool cannot
                // answer a question whose call id we know.
                self.asks.retain(|a|a.kind==E::NeedsAnswer&&a.id.is_some());
            }
        } else if let Some(id)=id {
            if !self.ended_before_start.contains(id) {
                if self.ended_before_start.len()>=MAX_TOOLS {self.ended_before_start.remove(0);}
                self.ended_before_start.push(id.clone());
            }
        }
        // A request is open only while a call it can belong to is. One whose call was never seen ends with any call.
        let mut open:Vec<_>=self.tools.iter().filter(|t|!t.ended).collect();
        self.asks.retain(|a|{
            let call=open.iter().position(|t|match &a.id {Some(id)=>*id==t.id,None=>a.name.is_none()||a.name==t.name});
            call.map(|i|open.remove(i)).is_some()
        });
    }
}
impl Waits {
    pub fn new(went_on_ms:Option<u64>)->Self {Self{agents:HashMap::new(),went_on_ms,answered_ids:Vec::new()}}
    /// Sees every event an adapter is about to send, in order, and corrects the ones that end a tool call.
    /// `call` is the tool call of a hook, `mono` the monotonic clock.
    pub fn observe(&mut self,e:&mut AgentEvent,call:Option<Call>,mono:u64) {
        let hook=e.source==EventSource::Hook;
        let (name,id)=call.map_or((None,None),|c|(hash(c.name),c.id));
        match e.kind {
            E::TurnStart if !hook=>{},
            // The end of another turn, such as one in the copied history of a resumed Codex session, answers nothing.
            E::TurnEnd|E::TurnInterrupted|E::Error|E::LimitHit if self.agents.get(&e.instance).is_some_and(|a|a.is_of_other_turn(e))=>{},
            E::TurnStart|E::TurnEnd|E::TurnInterrupted|E::Error|E::LimitHit|E::SessionEnd=>{self.agents.remove(&e.instance);},
            E::Answered if e.source==EventSource::Registry=>{self.agents.remove(&e.instance);},
            E::Heartbeat if hook=>if let Some(id)=id {self.agent(&e.instance).start(id,name,mono);},
            E::NeedsPermission|E::NeedsAnswer if hook&&e.confidence==Confidence::Exact=>{
                // A log Answered for this exact id already arrived: the opening hook is a late copy.
                if e.kind==E::NeedsAnswer&&e.request_id.as_ref().is_some_and(|r|self.answered_ids.contains(r)) {
                    if let Some(id)=e.request_id.clone() {
                        let agent=self.agent(&e.instance);
                        agent.start(id.clone(),name,mono);
                        // The recorded output already ended this call: it must not stay open for later requests.
                        if let Some(tool)=agent.tools.iter_mut().find(|t|t.id==id) {tool.ended=true;}
                    }
                    e.kind=E::Heartbeat;e.request_id=None;e.detail=None;
                    return;
                }
                let agent=self.agent(&e.instance);
                if let Some(id)=&e.request_id {agent.start(id.clone(),name,mono);}
                // A notification names no tool. It only repeats an open request of its kind.
                if name.is_some()||agent.asks.iter().all(|a|a.kind!=e.kind) {agent.ask(Ask{kind:e.kind,id:e.request_id.clone(),name,at:mono,turn:e.turn_id.clone()});}
            },
            E::ToolEnd|E::Answered=>{
                // Remember the exact answered id so a later opening hook for it is dropped.
                if e.kind==E::Answered {
                    if let Some(r)=&e.request_id {
                        if !self.answered_ids.contains(r) {self.answered_ids.push(r.clone());}
                        while self.answered_ids.len()>64 {self.answered_ids.remove(0);}
                    }
                }
                // The log also brings the last results of a helper that has ended. They must not fill the memory with
                // agents that are gone: when it is full, the open requests of everybody are forgotten.
                if !hook&&!self.agents.contains_key(&e.instance) {return;}
                let went_on_ms=self.went_on_ms;
                let agent=self.agent(&e.instance);
                if e.kind==E::Answered&&e.request_id.is_none()&&name.is_none() {
                    // The answer to a dialog that only a notification told about (an MCP server's form).
                    agent.asks.retain(|a|a.kind!=E::NeedsAnswer||a.id.is_some()||a.name.is_some());
                } else {agent.end(e.request_id.as_ref(),went_on_ms);}
                if !agent.asks.is_empty() {
                    e.kind=E::Heartbeat;e.request_id=None;
                } else if agent.several {
                    // The collector may still refuse a log's copy (a hook spoke moments before), so only a hook ends this.
                    agent.several=!hook;
                    e.kind=E::Answered;e.request_id=None;e.detail=None;
                }
            },
            _=>{},
        }
    }
    /// The agents with an open request.
    pub fn waiting(&self)->impl Iterator<Item=&String> {self.agents.iter().filter(|(_,a)|!a.asks.is_empty()).map(|(id,_)|id)}
    fn agent(&mut self,instance:&str)->&mut Agent {
        if self.agents.len()>=MAX_INSTANCES&&!self.agents.contains_key(instance) {
            // Forget a quiet agent first, then one with an open call, and one that waits only when all of them wait.
            let victim=self.agents.iter().min_by_key(|(_,a)|(!a.asks.is_empty(),a.tools.iter().any(|t|!t.ended))).map(|(id,_)|id.clone());
            if let Some(id)=victim {self.agents.remove(&id);}
        }
        self.agents.entry(instance.to_owned()).or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use busyholm_contracts::common::{Host,Version};

    fn event(instance:&str,kind:E)->AgentEvent {
        AgentEvent{v:Version,agent:AgentTool::Codex,instance:instance.into(),parent:None,root_id:"root".into(),account_id:None,
            session_id:None,turn_id:None,request_id:None,host:Host::Cli,kind,source:EventSource::Hook,confidence:Confidence::Exact,
            t:0,et:None,detail:None,usage:None,limit:None,tokens_delta:None}
    }
    fn hook(waits:&mut Waits,instance:&str,kind:E,id:Option<String>,mono:u64) {
        let mut e=event(instance,kind);
        waits.observe(&mut e,Some(Call{name:Some("Bash"),id}),mono);
    }

    #[test]
    fn a_full_memory_forgets_a_quiet_agent_before_one_that_waits() {
        let mut waits=Waits::new(None);
        hook(&mut waits,"waiter",E::Heartbeat,Some("permissioned".into()),0);
        hook(&mut waits,"waiter",E::NeedsPermission,None,1);
        for n in 0..255 {hook(&mut waits,&format!("quiet-{n}"),E::Heartbeat,Some(format!("call-{n}")),2+n as u64);}
        assert_eq!(waits.agents.len(),MAX_INSTANCES);
        hook(&mut waits,"newcomer",E::Heartbeat,Some("new-call".into()),300);
        assert_eq!(waits.agents.len(),MAX_INSTANCES);
        assert!(waits.waiting().any(|id|id=="waiter"),"the open request was forgotten");
    }
}
