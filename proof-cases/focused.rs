#[test] fn check_short(){
 let mut f=std::fs::File::create("short.jsonl").unwrap();
 for case_ in ["stop","error","answer","normal","small-back","capacity"] {
  let clock=Arc::new(FakeClock::new(NOW));let mut c=Collector::new(clock.clone(),4);
  let mut send=|id:u64,kind:&'static str|{
   clock.advance(300);
   let mut ev=simple(kind,id,None,"opencode",5);ev.source="plugin";
   if matches!(kind,"needs_answer"|"answered"){ev.request_id=Some(id+11);}
   let out=c.ingest(to_event(&ev,clock.now_ms()));
   if let Err(e)=&out{println!("CHECK {case_} id={id} {kind} result={e:?}");}
   let s=c.snapshot();
   writeln!(f,"{}",json!({"case":case_,"mono":clock.monotonic_ms(),"now":clock.now_ms(),"kind":kind,"out":out.unwrap_or_default(),"count":s.attention.needs_you})).unwrap();
  };
  if case_=="capacity"{
   for id in 1..=64{send(id,"turn_start");send(id,"turn_end");}
   send(65,"needs_answer");clock.advance(45_000);send(1,"heartbeat");continue;
  }
  send(1,"turn_start");
  if case_=="small-back" {clock.set_wall(clock.now_ms()-3000);send(1,"needs_answer");clock.advance(7000);send(1,"heartbeat");continue;}
  send(1,"needs_answer");
  if case_!="normal"{clock.set_wall(clock.now_ms()-3600*1000);}
  send(1,match case_{"error"=>"error","answer"=>"answered",_=>"turn_end"});
  clock.advance(60_000);send(2,"turn_start");
 }
}
