fn servers_test()->World<sidecar::OpenCodeWithProcesses>{
 World::new(vec![process("opencode",7),process("opencode",8)],|s|sidecar::opencode_adapter(OpenCodeAdapter::new("/data/opencode".into()),Some(Box::new(s))))
}
fn traffic(path:&str,key:&str)->Vec<serde_json::Value>{
 let j:serde_json::Value=serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();j[key].as_array().unwrap().clone()
}
fn deliver(w:&mut World<sidecar::OpenCodeWithProcesses>,mut v:serde_json::Value,pid:u32){
 if v.get("pid").is_some(){v["pid"]=json!(pid);}
 w.clock.advance(300);v["et"]=json!(w.ctx.now_ms());
 for e in w.adapter.map_hook(v.to_string().as_bytes(),&w.ctx).unwrap(){w.core.ingest(e).unwrap();}
}
#[test] fn check_running_child(){
 let mut w=servers_test();
 for v in traffic("local.json","parent"){deliver(&mut w,v,7);}
 for v in traffic("local.json","worker"){assert!(v.get("psid").is_some());deliver(&mut w,v,8);}
 w.wait(6);
 let states=|w:&World<sidecar::OpenCodeWithProcesses>|w.core.snapshot().agents.iter().map(|a|format!("{:?}",a.state)).collect::<Vec<_>>();
 let before=states(&w);
 *w.procs.0.lock().unwrap()=Ok(vec![process("opencode",8)]);w.wait(15);
 let after=states(&w);w.wait(12);let later=states(&w);
 let mut beat=traffic("local.json","worker").remove(0);beat["type"]=json!("tokens");beat["tok"]=json!(0);deliver(&mut w,beat,8);
 println!("CHECK still running before={before:?} +15={after:?} +27={later:?} after heartbeat={:?}",states(&w));
 assert!(after.contains(&"Working".to_string()));
}
#[test] fn check_restart(){
 for restart in [false,true]{
  let mut w=servers_test();let mut seen=Vec::new();
  for (n,v) in traffic("local.json","parallel").into_iter().enumerate(){
   if restart&&n==3 {
    let p=w.core.pending_alerts();w.clock.advance(5000);w.core=Collector::new(w.clock.clone(),1);w.core.restore_pending(p).unwrap();
   }
   deliver(&mut w,v,8);seen.push(w.wait(1));
  }
  println!("CHECK two requests restart={restart} counts={seen:?}");assert_eq!(seen,vec![0,1,1,1,0]);
 }
}
#[test] fn check_version_pair(){
 for file in ["local.json","released.json","candidate.json"]{
  let mut w=servers_test();let mut seen=vec![];let mut refused=0;
  for v in traffic(file,"parallel"){
   match w.adapter.map_hook(v.to_string().as_bytes(),&w.ctx) {
    Ok(events)=>for e in events{w.core.ingest(e).unwrap();},Err(_)=>refused+=1,
   };seen.push(w.wait(1));
  }
  println!("CHECK pair sender={file} refused={refused} waits={seen:?}");
 }
}
#[test] fn check_stale_ask(){
 let mut w=servers_test();let mut seen=vec![];
 for v in traffic("local.json","doubled"){deliver(&mut w,v,7);seen.push(w.wait(1));}
 println!("CHECK doubled while live {seen:?}");assert_eq!(seen.last(),Some(&0));
}
#[test] fn check_limit(){
 let mut w=servers_test();let mut seen=vec![];
 for v in traffic("local.json","limit"){deliver(&mut w,v,7);w.wait(1);seen.push(format!("{:?}",w.core.snapshot().agents[0].state));}
 println!("CHECK limit transitions {seen:?}");
}
#[test] fn check_codex_prompt(){
 let mut failures=0;
 for gap in [5,500,5200] {for order in [0,1,2]{
  let mut w=World::new(vec![],|_|CodexAdapter::new());
  let prompt=json!({"turn_id":"turn1"});let ask=json!({"turn_id":"turn1","tool_use_id":"call1","tool_name":"request_user_input"});
  if order!=1 {w.hook("UserPromptSubmit",prompt.clone());}
  w.hook("PreToolUse",ask.clone());let a=w.wait(0);
  w.clock.advance(gap);if order!=0{w.hook("UserPromptSubmit",prompt.clone());}
  let b=w.wait(12);w.hook("PostToolUse",ask.clone());let c=w.wait(1);
  println!("CHECK Codex order={order} gap={gap} waiting={a},{b},{c}");
  if (a,b,c)!=(1,1,0){failures+=1;}
 }}
 assert_eq!(failures,0);
}
#[test] fn check_codex_prior_stop(){
 for same in [false,true]{
  let mut w=World::new(vec![],|_|CodexAdapter::new());
  w.hook("UserPromptSubmit",json!({"turn_id":"first"}));w.wait(1);
  w.hook("Stop",json!({"turn_id":"first"}));w.wait(2);
  if same {w.hook("UserPromptSubmit",json!({"turn_id":"next"}));}
  let ask=json!({"turn_id":"next","tool_use_id":"call2","tool_name":"request_user_input"});
  w.hook("PreToolUse",ask);let a=w.wait(1);w.hook("Stop",json!({"turn_id":"next"}));let b=w.wait(1);
  println!("CHECK Codex missing prompt={} before={a} after stop={b} state={:?}",!same,w.core.snapshot().agents[0].state);
 }
}
