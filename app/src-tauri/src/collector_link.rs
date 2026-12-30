//! The real WP-03 collector behind the shell's `Collector` trait (cargo feature `collector`).
//!
//! The shell only uses the sidecar crate's published entry point, `sidecar::run` (the collector service:
//! receiver, state machine, usage store, ledger accrual, with the Claude and Codex hook adapters behind an
//! `AdapterRouter`), on a thread the hub owns. The collector
//! persists `ledger.json` and `pending-alerts.json` itself, in the same SPEC 6.8 data folder; the
//! shell writes neither file, so there is still exactly one writer per file.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use collector::{Clock, CollectorOutput, EventBus, Origin, OriginSink, SystemClock};
use sidecar::Roots;

use crate::hub::{Collector, Feed, FeedSender};

pub struct RealCollector {
    pub data_dir: PathBuf,
    pub seed: u32,
    /// INT-2: where the installer's hook state comes from; attached to each run's event bus.
    pub hooks: Option<crate::hooks_link::HooksLink>,
    pub skip_flush: Arc<AtomicBool>,
    /// Where each agent's hooks come from; read by the shell when a click asks for the agent.
    pub apps: crate::agent_apps::AgentApps,
    /// The opt-in history import; it reads through this run's collector.
    pub history: Option<crate::history_link::HistoryLink>,
}

impl RealCollector {
    pub fn new(data_dir: PathBuf) -> Self {
        // Only used when no ledger exists yet (the collector loads the stored seed otherwise).
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        RealCollector { data_dir, seed: h.finish() as u32, hooks: None, skip_flush: Arc::new(AtomicBool::new(false)), apps: Default::default(), history: None }
    }

    pub fn with_hooks(mut self, hooks: crate::hooks_link::HooksLink) -> Self {
        self.hooks = Some(hooks);
        self
    }

    pub fn with_history(mut self, history: crate::history_link::HistoryLink) -> Self {
        self.history = Some(history);
        self
    }

    pub fn with_apps(mut self, apps: crate::agent_apps::AgentApps) -> Self {
        self.apps = apps;
        self
    }
}

/// CLAUDE_CONFIG_DIR or ~/.claude; CODEX_HOME or ~/.codex: the same folders Connect edits.
pub fn roots() -> Roots {
    Roots::from_env_with(&crate::shell_env::var)
}

impl Collector for RealCollector {
    fn name(&self) -> &'static str {
        "collector"
    }

    fn set_skip_flush(&mut self, skip_flush: Arc<AtomicBool>) {
        self.skip_flush = skip_flush;
    }

    fn run(&mut self, out: &FeedSender, stop: &AtomicBool) -> Result<(), String> {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let bus = EventBus::bounded(4096);
        let sender = bus.sender();
        // The sidecar router maps the hook BODY the shim posts (a NormalizedMapper would answer every real
        // hook with 400, INTEGRATION.md section 2).
        let roots = roots();
        let done = AtomicBool::new(false);
        let skip_flush = self.skip_flush.clone();
        // INT-2: the installer's hook state goes to this run's bus; the link replays the newest reports now.
        if let Some(link) = &self.hooks {
            let hooks_sender = sender.clone();
            link.attach(Box::new(move |tool, status| hooks_sender.hooks(tool, status).is_ok()));
        }
        if let Some(history) = &self.history {
            let (roots, clock, counted) = (roots.clone(), clock.clone(), sender.clone());
            history.attach(Arc::new(move |first, stop, progress| sidecar::history::import(&roots, clock.as_ref(), first, stop, progress)), Arc::new(move |days| counted.history(days).is_ok()));
        }
        let apps = self.apps.clone();
        let origins = look_up_aside(move |agents, o| apps.record(agents, crate::platform::agent_app(o.parent, o.app.as_deref())));
        std::thread::scope(|s| {
            // Turn the hub's stop flag into the collector's own shutdown message.
            s.spawn(|| {
                while !stop.load(Ordering::SeqCst) && !done.load(Ordering::SeqCst) {
                    // Two wakeups a second; the collector's own budget is 10 per second (SPEC 6.7).
                    std::thread::sleep(Duration::from_millis(500));
                }
                if skip_flush.load(Ordering::SeqCst) {
                    let _ = sender.shutdown_without_flush();
                } else {
                    let _ = sender.shutdown();
                }
            });
            let r = sidecar::run_with_origins(self.data_dir.clone(), self.seed, &roots, clock, bus, Some(origins), |o| {
                let ok = match o {
                    CollectorOutput::Snapshot(s) => out.send(Feed::Snapshot(s)),
                    CollectorOutput::Runouts(runouts) => out.send(Feed::Runouts(runouts.into_iter().map(|r| crate::hub::UsageRunout {
                        provider: r.provider, window: r.window, account_id: r.account_id, root_id: r.root_id, runout_at: r.runout_at,
                    }).collect())),
                    CollectorOutput::Moment(m) => out.send(Feed::Moment(m)),
                    CollectorOutput::Ledger(l) => out.send(Feed::Ledger(l)),
                };
                if ok { Ok(()) } else { Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "hub closed")) }
            });
            done.store(true, Ordering::SeqCst);
            if let Some(link) = &self.hooks {
                link.detach();
            }
            if let Some(history) = &self.history {
                history.detach();
            }
            r.map_err(|e| format!("collector: {}", e.kind()))
        })
    }
}

/// A hook waits this long for the lookup of its app: until it is answered its process is sure to be there.
const LOOKUP: Duration = Duration::from_millis(100);

/// Runs `look_up` on a thread of its own. It asks macOS about running apps, and a slow answer must not hold an alert
/// back. While one hangs, a few hooks wait for `LOOKUP` and the rest go on at once.
fn look_up_aside(look_up: impl Fn(&[&str], &Origin) + Send + 'static) -> OriginSink {
    type Job = (Vec<String>, Origin, mpsc::Sender<()>);
    let (jobs, inbox) = mpsc::sync_channel::<Job>(4);
    let _ = std::thread::Builder::new().name("bh-agent-apps".into()).spawn(move || {
        for (agents, origin, done) in inbox {
            look_up(&agents.iter().map(String::as_str).collect::<Vec<_>>(), &origin);
            let _ = done.send(());
        }
    });
    Arc::new(move |agents, origin| {
        let (done, answer) = mpsc::channel();
        if jobs.try_send((agents.iter().map(|a| a.to_string()).collect(), origin.clone(), done)).is_ok() {
            let _ = answer.recv_timeout(LOOKUP);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_waits_for_its_app_but_not_for_a_system_that_hangs() {
        let origin = Origin { parent: Some(42), app: None };
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = seen.clone();
        let sink = look_up_aside(move |agents, o| s.lock().unwrap().push((agents.join(","), o.parent)));
        sink(&["a", "b"], &origin);
        assert_eq!(*seen.lock().unwrap(), [("a,b".to_string(), Some(42))], "known before the hook is answered");

        let (_hold, held) = mpsc::channel::<()>();
        let sink = look_up_aside(move |_, _| { let _ = held.recv(); });
        let start = std::time::Instant::now();
        for _ in 0..200 {
            sink(&["a"], &origin);
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }
}
