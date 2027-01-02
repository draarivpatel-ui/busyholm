#[test]
fn check_pressure(){
 let data=PathBuf::from("/pressure/live");
 let clock:Arc<dyn Clock>=Arc::new(SystemClock);
 let bus=EventBus::bounded(64);let sender=bus.sender();
 let (tx,outputs)=mpsc::channel();let (done_tx,done)=mpsc::channel();
 let config=ServiceConfig::new(data.clone());let mapper=Arc::new(NormalizedMapper{clock:clock.clone()});
 std::thread::spawn(move||{let r=collector::run_service(config,bus,clock,mapper,move|o:CollectorOutput|{let _=tx.send(serde_json::to_value(&o).unwrap());Ok(())});let _=done_tx.send(r);});
 assert!(wait_for(&outputs,|v|v["type"]=="ledger"));
 let pending=data.join("pending-alerts.json");
 let read=||serde_json::from_slice::<Value>(&std::fs::read(&pending).unwrap()).unwrap()["alerts"].as_array().unwrap().len();
 for kind in ["turn_start","needs_permission"]{sender.send(event(kind,1)).unwrap();}
 assert!(wait_for(&outputs,|v|v["data"]["kind"]=="needs_you"));assert_eq!(read(),1);
 let err=std::fs::write("/pressure/pad",vec![1u8;5*1024*1024]).unwrap_err();assert_eq!(err.raw_os_error(),Some(28));
 sender.send(event("answered",1)).unwrap();assert!(wait_for(&outputs,|v|v["data"]["kind"]=="answered"));
 let before=read();std::fs::remove_file("/pressure/pad").unwrap();
 sender.send(event("heartbeat",2)).unwrap();
 let end=Instant::now()+Duration::from_secs(4);while read()>0&&Instant::now()<end{std::thread::sleep(Duration::from_millis(25));}
 let after=read();sender.shutdown().unwrap();done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
 println!("CHECK disk ENOSPC while answering prior={before} after recovery={after}");assert_eq!(after,0);
}
