// Follows the Spec, FakeClock and Rng helpers in random_event_orders.rs.
#[path="harness/notify.rs"] mod notify;
use collector::CollectorOutput;
use std::io::Write;
use std::collections::BTreeMap;
#[test] fn check_lives(){
 let mut rng=Rng(14012027);let mut f=std::fs::File::create("trace.jsonl").unwrap();
 let prefs=notify::Prefs{needs_you:true,renotify:false,long_turn:false,errors:false};
 for n in [1u64,3,8,16,32,64,70] {
  let clock=Arc::new(FakeClock::new(NOW));let mut c=Collector::new(clock.clone(),4);
  let mut bell=notify::Notifier::ordered();let mut truth=BTreeMap::new();
  let mut rings=0;let mut wanted=0;let mut mismatch=0;let mut rejected=0;let mut steps=0;
  let mut order=(1..=n).collect::<Vec<_>>();
  for phase in 0..6 {
   for i in 0..order.len(){let j=rng.below(n) as usize;order.swap(i,j);}
   if phase==3 {clock.advance(9*3600*1000);}
   if phase==4 {clock.set_wall(clock.now_ms()-3600*1000);}
   if phase==5 {clock.set_wall(clock.now_ms()+3600*1000);}
   for &id in &order {
    let tool=["codex","claude","opencode"][(id%3) as usize];
    let (kind,next)=match phase{
      0=>("turn_start","working"),
      1=>("needs_answer","needs_you"),
      2|3=>("needs_answer","needs_you"),
      4 if id%3==0=>("turn_end","your_turn"),
      4 if id%5==0=>("error","error"),
      4=>("answered","working"),
      _ if id%3==0||id%5==0=>("turn_start","working"),
      _=>("turn_end","your_turn"),
    };
    if phase==2 && rng.chance(50){continue;}
    clock.advance(251+rng.below(50));
    let mut ev=simple(kind,id,None,tool,800+id%3);
    if tool=="opencode"{ev.source="plugin";}
    if tool=="codex"{ev.turn_id=Some(1000+id+if phase==5&&next=="working"{500}else{0});}
    if matches!(kind,"needs_answer"|"answered"){ev.request_id=Some(2000+id);}
    let out=match c.ingest(to_event(&ev,clock.now_ms())){Ok(out)=>out,Err(e)=>{if n<=64 {panic!("{e:?} {kind} {id}");}rejected+=1;continue;}};
    if phase==1{wanted+=1;}
    truth.insert(hex(id),next);steps+=1;
    for o in &out {rings+=match o{
       CollectorOutput::Snapshot(s)=>bell.on_snapshot_feed(s,clock.monotonic_ms(),&prefs).rings.len(),
       CollectorOutput::Moment(m)=>bell.on_moment_feed(m,clock.monotonic_ms(),&prefs).rings.len(),_=>0};}
    let s=c.snapshot();s.validate().unwrap();let got=s.agents.iter().map(|a|(a.id.clone(),serde_json::to_value(a.state).unwrap().as_str().unwrap().to_string())).collect::<BTreeMap<_,_>>();
    if truth.iter().any(|(id,state)|got.get(id).map(String::as_str)!=Some(*state))||rings!=wanted {mismatch+=1;}
    writeln!(f,"{}",json!({"n":n,"phase":phase,"mono":clock.monotonic_ms(),"now":clock.now_ms(),"kind":kind,"out":out,"truth":truth})).unwrap();
   }
  }
  println!("CHECK random n={n} steps={steps} cap_rejects={rejected} model_or_ring_mismatches={mismatch} rings={rings}/{wanted}");
 }
}
