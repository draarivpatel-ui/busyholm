//! An alert that was open when the computer went down: no agent survives that, so it does not come back.
//! The complete keyed-request file is held to the same boot rule and is never trusted without the visible
//! v1 record that gives it context.
use std::{path::PathBuf,sync::Arc};
use collector::{Clock,EventBus,NormalizedMapper,ServiceConfig,SystemClock,contracts::pending_alerts::PendingAlerts};
use serde_json::{json,Value};

fn data_dir(name:&str)->PathBuf {
    let data=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test-output").join(format!("{}-{name}",std::process::id()));
    let _=std::fs::remove_dir_all(&data);std::fs::create_dir_all(&data).unwrap();data
}
fn run_service(data:PathBuf,booted_at:Option<u64>) {
    let clock:Arc<dyn Clock>=Arc::new(SystemClock);
    let mut config=ServiceConfig::new(data);config.booted_at=booted_at;
    let bus=EventBus::bounded(8);bus.sender().shutdown().unwrap();
    collector::run_service(config,bus,clock.clone(),Arc::new(NormalizedMapper{clock}),|_|Ok(())).unwrap();
}
fn keyed_alert(agent:u64,request:u64,since:u64,confirmed:u64)->Value {
    json!({"agent":format!("{:032x}",agent),"tool":"opencode","host":"cli","root_id":format!("{:032x}",3),"account_id":null,"session_id":null,
        "request_id":format!("{:032x}",request),"reason":"permission","since":since,"last_confirmed_at":confirmed})
}
fn keyed_open(agent:u64,request:u64,since:u64,confirmed:u64)->Value {
    json!({"agent":format!("{:032x}",agent),"request_id":format!("{:032x}",request),"reason":"permission","since":since,"last_confirmed_at":confirmed})
}
fn write_pair(data:&std::path::Path,saved_at:u64,alert:Value,visible:Value,hidden:Vec<Value>) {
    std::fs::write(data.join("pending-alerts.json"),json!({"schema_version":1,"privacy":{"containsText":false},"saved_at":saved_at,"alerts":[alert]}).to_string()).unwrap();
    std::fs::write(data.join("pending-open.json"),json!({"schema_version":2,"privacy":{"containsText":false},"saved_at":saved_at,"visible":[visible],"entries":hidden}).to_string()).unwrap();
}
fn hidden_after_restart(name:&str,booted_at:Option<u64>,saved_open:u64,saved_alerts:u64,alert:Value,visible:Value,hidden:Vec<Value>)->(usize,usize) {
    let data=data_dir(name);
    std::fs::write(data.join("pending-alerts.json"),json!({"schema_version":1,"privacy":{"containsText":false},"saved_at":saved_alerts,"alerts":[alert]}).to_string()).unwrap();
    std::fs::write(data.join("pending-open.json"),json!({"schema_version":2,"privacy":{"containsText":false},"saved_at":saved_open,"visible":[visible],"entries":hidden}).to_string()).unwrap();
    run_service(data.clone(),booted_at);
    let open:Value=serde_json::from_slice(&std::fs::read(data.join("pending-open.json")).unwrap()).unwrap();
    let out=(open["visible"].as_array().map_or(0,Vec::len),open["entries"].as_array().map_or(0,Vec::len));
    let _=std::fs::remove_dir_all(data);out
}

fn alerts_after_start(booted_at:Option<u64>)->usize {
    let data=data_dir("reboot");
    let clock:Arc<dyn Clock>=Arc::new(SystemClock);let now=clock.now_ms();
    let alert=json!({"agent":format!("{:032x}",5),"tool":"codex","host":"cli","root_id":format!("{:032x}",3),"account_id":null,"session_id":null,
        "request_id":null,"reason":"permission","since":now-60_000,"last_confirmed_at":now-60_000});
    std::fs::write(data.join("pending-alerts.json"),json!({"schema_version":1,"privacy":{"containsText":false},"saved_at":now-60_000,"alerts":[alert]}).to_string()).unwrap();
    run_service(data.clone(),booted_at.map(|ago|now-ago));
    let left:PendingAlerts=serde_json::from_slice(&std::fs::read(data.join("pending-alerts.json")).unwrap()).unwrap();
    assert!(!data.join("pending-alerts.json.corrupt").exists());
    let _=std::fs::remove_dir_all(data);left.alerts.len()
}

#[test]
fn an_alert_from_before_the_last_start_of_the_computer_is_dropped() {
    assert_eq!(alerts_after_start(Some(30_000)),0,"the computer started after the alert");
    assert_eq!(alerts_after_start(Some(90_000)),1);
    assert_eq!(alerts_after_start(None),1,"not known");
}

#[test]
fn a_matching_complete_file_restores_the_hidden_request() {
    let now=SystemClock.now_ms();let since=now-10_000;
    let (visible,hidden)=hidden_after_restart("open-match",None,since,since,
        keyed_alert(5,71,since,since),keyed_open(5,71,since,since),vec![keyed_open(5,70,since-1000,since-1000)]);
    assert_eq!((visible,hidden),(1,1),"the same saved_at and the same visible record make the hidden record trustworthy");
}

#[test]
fn either_direction_of_a_split_write_hides_the_hidden_request() {
    let now=SystemClock.now_ms();let since=now-10_000;
    // Newer complete file, but the newer visible answer in the v1 file does not match it.
    let (_,hidden_newer)=hidden_after_restart("open-newer-mismatch",None,since+1000,since,
        keyed_alert(5,71,since,since),keyed_open(5,72,since,since),vec![keyed_open(5,70,since-1000,since-1000)]);
    assert_eq!(hidden_newer,0,"a kill after only pending-open.json was written leaves a mismatch that must not be trusted");
    // Older complete file, as when only pending-alerts.json reached the disk. The records happen to match,
    // but the file is older and still does not count.
    let (_,hidden_older)=hidden_after_restart("open-older",None,since-1000,since,
        keyed_alert(5,71,since,since),keyed_open(5,71,since,since),vec![keyed_open(5,70,since-1000,since-1000)]);
    assert_eq!(hidden_older,0,"a kill after only pending-alerts.json was written leaves an older sidecar");
}

#[test]
fn a_0_1_14_write_in_between_makes_the_sidecar_too_old() {
    let now=SystemClock.now_ms();let since=now-10_000;
    let (_,hidden)=hidden_after_restart("open-0114-between",None,since-1000,since,
        keyed_alert(5,71,since,since),keyed_open(5,71,since,since),vec![keyed_open(5,70,since-1000,since-1000)]);
    assert_eq!(hidden,0,"an older Busyholm rewrote only the v1 file, so the complete file is stale");
}

#[test]
fn the_boot_rule_applies_to_every_restored_request() {
    let now=SystemClock.now_ms();let boot=now-60_000;let visible_at=now-10_000;let hidden_at=now-90_000;
    let (visible,hidden)=hidden_after_restart("open-boot",Some(boot),visible_at,visible_at,
        keyed_alert(5,71,visible_at,visible_at),keyed_open(5,71,visible_at,visible_at),vec![keyed_open(5,70,hidden_at,hidden_at)]);
    assert_eq!((visible,hidden),(1,0),"the visible request after boot stays; its older hidden request does not");
}

#[cfg(any(target_os="macos",target_os="linux"))]
#[test]
fn the_start_of_the_computer_is_known_and_lies_in_the_past() {
    let at=collector::booted_at().unwrap();
    assert!(at>1_577_836_800_000&&at<=SystemClock.now_ms(),"{at}");
}
