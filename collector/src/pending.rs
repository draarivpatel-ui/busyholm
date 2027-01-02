//! The complete keyed-request picture behind `pending-alerts.json`.
//!
//! `pending-alerts.json` stays the v1 file older Busyholm versions read: one visible alert per agent.
//! This private file is written first and has the same `saved_at`. Its `visible` records repeat every
//! keyed visible request and `entries` holds the keyed OpenCode prompts waiting behind them. Ids,
//! reasons and times only: no text, no paths. Older versions ignore the file. At startup it counts only
//! when it is not older than `pending-alerts.json` and the overlapping visible records agree.

use busyholm_contracts::common::{NeedsYouReason, Privacy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const FILE_NAME: &str = "pending-open.json";
const MAX_ENTRIES: usize = 64 * 63;
const MAX_VISIBLE: usize = 64;

/// One keyed OpenCode prompt hidden behind the visible alert of `agent`. Ids, reasons and times only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenRequest {
    /// Snapshot agent id whose visible alert this prompt waits behind.
    pub agent: String,
    pub request_id: String,
    pub reason: NeedsYouReason,
    /// When the prompt started waiting.
    pub since: u64,
    /// The last time a fresh signal confirmed it.
    pub last_confirmed_at: u64,
}

/// The complete private file. It is not a second public contract: the visible alert stays in
/// `pending-alerts.json` so a person can go back to an older Busyholm.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingOpenRequests {
    pub schema_version: u32,
    pub privacy: Privacy,
    pub saved_at: u64,
    /// The keyed visible requests, repeated here so the hidden list cannot be read without its context.
    pub visible: Vec<OpenRequest>,
    /// Keyed requests waiting behind the visible one of the same agent.
    pub entries: Vec<OpenRequest>,
}

fn id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn ms(t: u64) -> bool {
    (946684800000..=4102444800000).contains(&t)
}

impl PendingOpenRequests {
    pub fn new(saved_at: u64, visible: Vec<OpenRequest>, entries: Vec<OpenRequest>) -> Self {
        Self { schema_version: 2, privacy: Privacy::default(), saved_at, visible, entries }
    }
    pub fn validate(&self) -> Result<(), ()> {
        if self.schema_version != 2
            || self.privacy != Privacy::default()
            || !ms(self.saved_at)
            || self.visible.len() > MAX_VISIBLE
            || self.entries.len() > MAX_ENTRIES
        {
            return Err(());
        }
        let mut seen = BTreeSet::new();
        let mut visible_agents = BTreeSet::new();
        for r in &self.visible {
            if !id(&r.agent) || !id(&r.request_id) || !ms(r.since) || !ms(r.last_confirmed_at) || !visible_agents.insert(r.agent.as_str()) || !seen.insert((&r.agent, &r.request_id)) {
                return Err(());
            }
        }
        for r in &self.entries {
            if !id(&r.agent)
                || !id(&r.request_id)
                || !ms(r.since)
                || !ms(r.last_confirmed_at)
                || !visible_agents.contains(r.agent.as_str())
                || !seen.insert((&r.agent, &r.request_id))
            {
                return Err(());
            }
        }
        Ok(())
    }
}
