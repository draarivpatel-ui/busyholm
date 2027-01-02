// Feed the actual existing parent and worker records, then quiet-turn heartbeats.
#[test] fn recover_worker(){
 let mut samples=vec![];
 let mut w=servers_test();
 for v in traffic("local.json","parent"){deliver(&mut w,v,7);}
 for v in traffic("local.json","worker"){deliver(&mut w,v,8);}
 w.wait(6);
 samples.push(w.core.snapshot());
 *w.procs.0.lock().unwrap()=Ok(vec![process("opencode",8)]);w.wait(15);
 samples.push(w.core.snapshot());
 for gap in [19,40,40]{
   w.wait(gap);
   let mut beat=traffic("local.json","worker").remove(0);beat["type"]=json!("tokens");
   deliver(&mut w,beat,8);samples.push(w.core.snapshot());
 }
 std::fs::write("worker.json",serde_json::to_vec(&samples).unwrap()).unwrap();
}
