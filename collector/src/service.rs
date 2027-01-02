use std::{io,path::{Path,PathBuf},sync::Arc,time::Duration};
use busyholm_contracts::{Ledger,Validate,pending_alerts::PendingAlerts};
use crate::{CoverageFile,AdapterContext,AdapterRouter,Clock,Collector,CollectorInput,CollectorOutput,EventBus,HookMapper,IdentityHasher,Receiver,ReceiverCredentials,private_io,origin::OriginSink,pending::{self,PendingOpenRequests},
    ledger::{Calendar,LocalCalendar}};

pub struct ServiceConfig {
    pub data_dir:PathBuf,pub seed:u32,
    /// Adapters to rebuild from at start and to poll while running. Hook bodies reach them through the
    /// `mapper` argument of `run_service`: pass the SAME router there (it is also a `HookMapper`).
    pub router:Option<Arc<AdapterRouter>>,
    /// How often the router is polled, in monotonic milliseconds (one wakeup per period; SPEC 6.7 allows 10/s).
    /// An adapter's file notice (`Waker`) polls earlier, at most once per `WAKE_MIN_MS`.
    pub poll_ms:u64,
    /// When the computer started, if known (`booted_at`): no agent that waited before that still runs.
    pub booted_at:Option<u64>,
    /// Hears which app each accepted hook came from (`origin`). Never stored.
    pub origins:Option<OriginSink>,
}
impl ServiceConfig {
    pub fn new(data_dir:PathBuf)->Self {Self{data_dir,seed:0,router:None,poll_ms:1000,booted_at:None,origins:None}}
}

/// The adapter context the service uses: the shared clock plus the per-install salt stored in the data folder.
/// Build the `AdapterRouter` from this BEFORE calling `run_service`, so hook-derived and log-derived ids match.
pub fn adapter_context(data_dir:&Path,clock:Arc<dyn Clock>)->io::Result<AdapterContext> {
    private_io::private_dir(data_dir)?;
    Ok(AdapterContext{clock,identities:IdentityHasher::new(private_io::load_salt(data_dir)?)})
}

/// A stored file that cannot be read or validated is moved aside (one `.corrupt` copy is kept) so the service
/// starts instead of failing forever; the next write creates a fresh file.
fn quarantine(path:&Path) {
    let mut name=path.file_name().map(|n|n.to_os_string()).unwrap_or_default();name.push(".corrupt");
    let _=std::fs::rename(path,path.with_file_name(name));
    eprintln!("collector: stored_file_quarantined");
}

/// Saves one file; false when that failed. A full disk must not silence the alerts, so the service goes on with what
/// it has in memory and the caller tries again later. One line tells about the first failure.
fn save<T:serde::Serialize>(path:&Path,value:&T,failing:&mut bool)->bool {
    let ok=private_io::atomic_json(path,value).is_ok();
    if !ok&&!*failing {eprintln!("collector: stored_file_not_saved");}
    *failing=!ok;ok
}

/// Apply the reboot rule to the complete keyed-request file as well as to the visible v1 alerts. A hidden
/// prompt belongs to its visible request, so it cannot outlive that request's own boot-time removal.
fn boot_filter_open(mut open:PendingOpenRequests,booted_at:Option<u64>)->PendingOpenRequests {
    open.visible.retain(|r|booted_at.map_or(true,|at|r.last_confirmed_at>=at));
    let live:std::collections::BTreeSet<_>=open.visible.iter().map(|r|r.agent.clone()).collect();
    open.entries.retain(|r|booted_at.map_or(true,|at|r.last_confirmed_at>=at)&&live.contains(&r.agent));
    open
}

/// The private file may be newer than the v1 file when a kill came between their writes. It must never be
/// older, and every keyed visible record has to agree exactly. A hidden record never counts without that context.
fn open_agrees_with_alerts(open:&PendingOpenRequests,alerts:&PendingAlerts)->bool {
    if open.saved_at<alerts.saved_at {return false;}
    for visible in &open.visible {
        let Some(a)=alerts.alerts.iter().find(|a|a.agent==visible.agent) else {return false};
        if a.request_id.as_ref()!=Some(&visible.request_id)
            ||a.reason!=visible.reason
            ||a.since!=visible.since
            ||a.last_confirmed_at!=visible.last_confirmed_at {return false;}
    }
    for a in &alerts.alerts {
        let Some(request)=a.request_id.as_ref() else {continue};
        if !open.visible.iter().any(|r|r.agent==a.agent&&r.request_id.as_str()==request.as_str()&&r.reason==a.reason&&r.since==a.since&&r.last_confirmed_at==a.last_confirmed_at) {return false;}
    }
    true
}


/// Write the status-line runout handoff when a snapshot and the matching runouts change. At most once
/// a minute otherwise: the shim treats anything a few minutes old as absent, and this clock field only
/// proves freshness. A write failure is not a collector failure.
fn update_usage_runout(data_dir:&Path,outputs:&[CollectorOutput],wall:u64,content:&mut Option<serde_json::Value>,written:&mut u64) {
    let limits=outputs.iter().find_map(|o|match o {CollectorOutput::Snapshot(s)=>Some(&s.limits),_=>None});
    let runouts=outputs.iter().find_map(|o|match o {CollectorOutput::Runouts(r)=>Some(r.as_slice()),_=>None});
    let (Some(limits),Some(runouts))=(limits,runouts) else {return};
    if !crate::usage_runout::enabled(data_dir) {
        // The app removes the file when the switch goes off; this takes away one written in that moment.
        if content.take().is_some() {let _=std::fs::remove_file(data_dir.join(crate::usage_runout::FILE_NAME));}
        return;
    }
    let compare=crate::usage_runout::comparison_value(limits,runouts);
    if compare.get("claude").and_then(|c|c.as_object()).map_or(true,|m|m.is_empty()) {return;}
    if content.as_ref()==Some(&compare)&&wall.saturating_sub(*written)<60000 {return;}
    let value=crate::usage_runout::value(limits,runouts,wall);
    let path=data_dir.join(crate::usage_runout::FILE_NAME);
    let _=private_io::atomic_json(&path,&value);
    // The switch can go off, and the app remove the file, between the look above and this write.
    if !crate::usage_runout::enabled(data_dir) {let _=std::fs::remove_file(path);return;}
    *content=Some(compare);
    *written=wall;
}

/// Woken polls are at least this far apart, so a burst of file notices (a busy rollout) cannot poll per line.
pub const WAKE_MIN_MS:u64=25;

/// Daily rolling copies of the ledger (SPEC 6.8): `backups/ledger-YYYY-MM-DD.json`, the newest 14 kept.
const BACKUPS:usize=14;
fn backup_name(name:&str)->bool {
    let b=name.as_bytes();
    name.len()==22&&name.starts_with("ledger-")&&name.ends_with(".json")
        &&[7,8,9,10,12,13,15,16].iter().all(|&i|b[i].is_ascii_digit())&&b[11]==b'-'&&b[14]==b'-'
}
/// Our own backup files, newest first (the names sort by date).
fn backup_names(dir:&Path)->Vec<String> {
    let mut names:Vec<String>=std::fs::read_dir(dir).map(|d|d.flatten().filter_map(|e|e.file_name().to_str().map(str::to_owned)).filter(|n|backup_name(n)).collect()).unwrap_or_default();
    names.sort_unstable_by(|a,b|b.cmp(a));names
}
/// Loads the newest backup that reads and validates. False when none does.
fn restore_backup(core:&mut Collector,dir:&Path)->bool {
    backup_names(dir).iter().any(|name|private_io::read_json::<Ledger>(&dir.join(name),32*1024*1024).ok().is_some_and(|l|core.load_ledger(l).is_ok()))
}
/// Writes today's copy once (the first valid ledger of the day) and prunes to the newest 14. A failed backup
/// never stops the service; the next day tries again.
fn roll_backup(data_dir:&Path,clock:&dyn Clock,ledger:&Ledger,done:&mut Option<String>) {
    let day=LocalCalendar.day(clock.now_ms());
    if done.as_deref()==Some(day.as_str()) {return;}
    let dir=data_dir.join("backups");
    let path=dir.join(format!("ledger-{day}.json"));
    let written=private_io::private_dir(&dir).and_then(|_|if std::fs::symlink_metadata(&path).is_ok() {Ok(())} else {private_io::atomic_json(&path,ledger)});
    if written.is_ok() {
        for old in backup_names(&dir).into_iter().skip(BACKUPS) {let _=std::fs::remove_file(dir.join(old));}
        *done=Some(day);
    }
}

/// Blocking worker entry point for a Tauri-owned thread or the stdio sidecar.
/// The app owns the callback and forwards validated outputs to its windows.
pub fn run_service(
    config:ServiceConfig,bus:EventBus,clock:Arc<dyn Clock>,mapper:Arc<dyn HookMapper>,
    mut output:impl FnMut(CollectorOutput)->io::Result<()>,
)->io::Result<()> {
    private_io::private_dir(&config.data_dir)?;
    private_io::remove_stale_temp_files(&config.data_dir);
    private_io::remove_stale_temp_files(&config.data_dir.join("backups"));
    let keys=ReceiverCredentials::load_or_create(&config.data_dir)?;
    let _salt=private_io::load_salt(&config.data_dir)?;
    let receiver=Receiver::start_with_origins(&config.data_dir.join("runtime.json"),keys,mapper,bus.sender(),config.origins.clone())?;
    let mut core=Collector::new(clock.clone(),config.seed);
    let mut failing=false;
    let ledger_path=config.data_dir.join("ledger.json");
    let loaded=if std::fs::symlink_metadata(&ledger_path).is_ok() {
        let ok=private_io::read_json::<Ledger>(&ledger_path,32*1024*1024).ok().and_then(|l|core.load_ledger(l).ok());
        if ok.is_none() {quarantine(&ledger_path);}
        ok
    } else {
        None
    };
    if loaded.is_none()&&restore_backup(&mut core,&config.data_dir.join("backups")) {
        // SPEC 6.8: a corrupt or missing ledger is replaced by the newest valid backup, written back at once so the
        // restore survives a kill (review r1 H7, review r2 P2-2). With no valid backup the service starts fresh.
        core.ledger().validate().map_err(|_|io::ErrorKind::InvalidData)?;
        save(&ledger_path,core.ledger(),&mut failing);
        eprintln!("collector: stored_file_restored_from_backup");
    }
    let mut backed_up=None;
    roll_backup(&config.data_dir,clock.as_ref(),core.ledger(),&mut backed_up);
    let pending_path=config.data_dir.join("pending-alerts.json");
    let mut pending_record=None;
    if std::fs::symlink_metadata(&pending_path).is_ok() {
        let loaded=private_io::read_json::<PendingAlerts>(&pending_path,256*1024).ok()
            .filter(|p|p.validate().is_ok())
            .map(|mut p|{p.alerts.retain(|a|config.booted_at.map_or(true,|at|a.last_confirmed_at>=at));p});
        if loaded.is_none() {quarantine(&pending_path);}
        pending_record=loaded;
    }
    let open_path=config.data_dir.join(pending::FILE_NAME);
    let mut open_record=None;
    if std::fs::symlink_metadata(&open_path).is_ok() {
        let loaded=private_io::read_json::<PendingOpenRequests>(&open_path,768*1024).ok()
            .filter(|p|p.validate().is_ok())
            .map(|p|boot_filter_open(p,config.booted_at));
        if loaded.is_none() {quarantine(&open_path);}
        open_record=loaded;
    }
    if let Some(p)=pending_record {
        let use_open=open_record.as_ref().is_some_and(|o|open_agrees_with_alerts(o,&p));
        let _=core.restore_pending(p);
        if use_open {
            if let Some(o)=open_record {let _=core.restore_open(o);}
        }
    }
    let resumed_path=config.data_dir.join("codex-resumed.json");
    if std::fs::symlink_metadata(&resumed_path).is_ok() {
        let loaded=private_io::read_json(&resumed_path,64*1024).ok().and_then(|ids|core.restore_resumed_sessions(ids).ok());
        if loaded.is_none() {quarantine(&resumed_path);}
    }
    let mut resumed=core.resumed_sessions().clone();
    // The proof that hooks deliver survives a restart (INT-1); a bad file is set aside like the others.
    let coverage_path=config.data_dir.join("coverage.json");
    if let Some(router)=&config.router {core.set_adapters(router.registered());}
    if std::fs::symlink_metadata(&coverage_path).is_ok() {
        let loaded=private_io::read_json::<CoverageFile>(&coverage_path,64*1024).ok().and_then(|f|core.restore_coverage(f).ok());
        if loaded.is_none() {quarantine(&coverage_path);}
    }
    let mut rebuild_outputs=Vec::new();
    if let Some(router)=&config.router {
        router.set_waker(bus.sender().waker());
        // Observations from the registry, recent transcripts and the process list; never earned history.
        let events=router.rebuild().unwrap_or_default();
        if !events.is_empty() {rebuild_outputs=core.rebuild(events).unwrap_or_default();}
    }
    rebuild_outputs.extend(core.tick());
    // What is on disk; `None` when it could not be saved. As in the live loop, saving comes before announcing.
    // The complete keyed-request file goes first with the same saved_at; the visible v1 file follows at once.
    let first_saved_at=core.pending_saved_at();
    let first_open=core.pending_open_at(first_saved_at);first_open.validate().map_err(|_|io::ErrorKind::InvalidData)?;
    let first=core.pending_alerts_at(first_saved_at);first.validate().map_err(|_|io::ErrorKind::InvalidData)?;
    let mut open_written=save(&open_path,&first_open,&mut failing);
    let mut pending_written=save(&pending_path,&first,&mut failing);
    let mut pending_shape=(first.alerts.clone(),first_open.visible.clone(),first_open.entries.clone());
    let first=core.coverage_record();
    let mut coverage=save(&coverage_path,&first,&mut failing).then_some(first);
    for o in rebuild_outputs{output(o)?;}
    // The loaded ledger goes out at once, so a window does not wait for the first flush.
    output(CollectorOutput::Ledger(core.ledger().clone()))?;
    let sender=bus.sender();
    let mut flushed=clock.monotonic_ms();let mut polled=flushed;let mut persisted=core.ledger().clone();
    // A wake that arrived less than WAKE_MIN_MS after the last poll waits for that gap, then polls.
    let mut woken=false;
    let mut flush_on_exit=true;
    let mut usage_runout_content=None;
    let mut usage_runout_written=0u64;
    loop {
        let now=clock.monotonic_ms();
        let mut wait=core.next_wake_ms().min(30000u64.saturating_sub(now.saturating_sub(flushed)));
        if config.router.is_some() {
            let period=if woken {WAKE_MIN_MS.min(config.poll_ms)} else {config.poll_ms};
            wait=wait.min(period.saturating_sub(now.saturating_sub(polled)));
        }
        let input=bus.receiver.recv_timeout(Duration::from_millis(wait.max(1)));
        // Saved at once and in one piece, not with the next flush.
        let history=matches!(input,Ok(CollectorInput::History(_)));
        let outputs=match input {
            Ok(CollectorInput::Event(e))=>core.ingest(e).unwrap_or_default(),
            Ok(CollectorInput::Rebuild(events))=>core.rebuild(events).unwrap_or_default(),
            Ok(CollectorInput::Hooks{tool,status})=>{core.set_hooks(tool,status);core.tick()},
            Ok(CollectorInput::History(days))=>{core.import_history(days);Vec::new()},
            Ok(CollectorInput::Wake)=>{woken=true;Vec::new()},
            Ok(CollectorInput::ShutdownWithoutFlush)=>{flush_on_exit=false;break;},
            Ok(CollectorInput::Shutdown)|Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>core.tick(),
        };
        update_usage_runout(&config.data_dir,&outputs,clock.now_ms(),&mut usage_runout_content,&mut usage_runout_written);
        let changed=!outputs.is_empty()||history;
        if let Some(router)=&config.router {
            let since=clock.monotonic_ms().saturating_sub(polled);
            if since>=config.poll_ms||(woken&&since>=WAKE_MIN_MS) {let _=router.poll(&sender);polled=clock.monotonic_ms();woken=false;}
        }
        // Persist BEFORE announcing: whatever a window has been shown (an alert, a counted turn) is already on
        // disk, so a kill right after the announcement loses nothing. Counts are written as soon as an event
        // changes them; pure time accrual is flushed every 30 s. When saving fails the announcement still goes out.
        let mut flushed_now=false;
        if config.data_dir.is_dir() {
            if &resumed!=core.resumed_sessions()&&save(&resumed_path,core.resumed_sessions(),&mut failing) {
                resumed=core.resumed_sessions().clone();
            }
            let saved_at=core.pending_saved_at();
            let current_open=core.pending_open_at(saved_at);
            let current=core.pending_alerts_at(saved_at);
            let shape=(current.alerts.clone(),current_open.visible.clone(),current_open.entries.clone());
            if shape!=pending_shape||!open_written||!pending_written {
                open_written=save(&open_path,&current_open,&mut failing);
                pending_written=save(&pending_path,&current,&mut failing);
                if open_written&&pending_written {pending_shape=shape;}
            }
            let current=core.coverage_record();
            if coverage.as_ref()!=Some(&current)&&save(&coverage_path,&current,&mut failing) {coverage=Some(current);}
            if changed||clock.monotonic_ms().saturating_sub(flushed)>=30000 {
                if core.ledger()!=&persisted {core.ledger().validate().map_err(|_|io::ErrorKind::InvalidData)?;
                    if save(&ledger_path,core.ledger(),&mut failing) {persisted=core.ledger().clone();}
                    flushed_now=true;
                    roll_backup(&config.data_dir,clock.as_ref(),core.ledger(),&mut backed_up);}
                if !changed {flushed=clock.monotonic_ms();}
            }
        }
        for o in outputs {output(o)?;}
        if flushed_now {output(CollectorOutput::Ledger(core.ledger().clone()))?;}
    }
    if flush_on_exit && config.data_dir.is_dir() {
        let outputs=core.tick();
        core.ledger().validate().map_err(|_|io::ErrorKind::InvalidData)?;
        // Every file gets its try, also when an earlier one failed.
        let ledger=private_io::atomic_json(&ledger_path,core.ledger());
        roll_backup(&config.data_dir,clock.as_ref(),core.ledger(),&mut backed_up);
        let saved_at=core.pending_saved_at();
        let open=private_io::atomic_json(&open_path,&core.pending_open_at(saved_at));
        let alerts=private_io::atomic_json(&pending_path,&core.pending_alerts_at(saved_at));
        let record=private_io::atomic_json(&coverage_path,&core.coverage_record());
        let resumed=private_io::atomic_json(&resumed_path,core.resumed_sessions());
        ledger.and(open).and(alerts).and(record).and(resumed)?;
        for o in outputs {let _=output(o);}
        let _=output(CollectorOutput::Ledger(core.ledger().clone()));
    }
    drop(receiver);Ok(())
}
