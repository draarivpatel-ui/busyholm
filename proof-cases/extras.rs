#[test] fn check_doc(){
 let s=sandbox();
 let value=r#"{"type":"command","command":"printf synthetic-status"}"#;
 let init=format!(r#"{{"env":{{"EXAMPLE":"synthetic-only"}},"statusLine":{value}}}"#);
 s.write_settings(init.as_bytes());
 let plan=s.install(&[ClaudeStatusline,ClaudeHooks,OpencodePlugin]);
 let m=fs::read_to_string(s.layout.manifest_path()).unwrap();
 let path=s.settings().to_str().unwrap().to_owned();
 let backup=s.layout.backups_dir().join(format!("{}.bak",sha(value.as_bytes())));
 let config_bak=fs::read_to_string(s.layout.backups_dir().join(format!("{}.bak",sha(init.as_bytes())))).unwrap();
 let saved=fs::read_to_string(&backup).unwrap();let plugin=fs::read_to_string(s.layout.opencode_plugin()).unwrap();
 let runtime=s.layout.runtime_path().to_str().unwrap().to_owned();
 println!("CHECK documentation keeps_settings_path={} preview_path={} runtime_path_in_js={} saved_original_status={} other_settings_in_backup={}",m.contains(&path),plan.diff_text().contains(&path),plugin.contains(&runtime),saved==value,config_bak.contains("synthetic-only"));
 s.disconnect(&[]);assert_eq!(s.read_settings(),init.as_bytes());assert!(!backup.exists());assert!(!config_bak.contains("synthetic-only"));
}
#[test] fn check_update(){
 let home=std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("update");
 let base=env!("CARGO_PKG_VERSION")=="0.1.12";
 let s=sandbox();let mut l=s.layout.clone();
 l.data_dir=home.join("data");l.claude_dir=home.join("claude");l.codex_dir=home.join("codex");l.opencode_dir=home.join("opencode");
 let i=Installer::new(l.clone());let mut src=s.sources.clone();src.shim_binary=home.join("bin");
 let all=[ClaudeHooks,ClaudeStatusline,CodexHooks,OpencodePlugin];
 if base{
   for dir in [&l.claude_dir,&l.codex_dir,&l.opencode_dir]{fs::create_dir_all(dir).unwrap();}
   fs::write(l.claude_settings(),S).unwrap();fs::write(l.codex_hooks(),C).unwrap();fs::write(&src.shim_binary,"#!/bin/sh\nexit 0\n").unwrap();
   fs::set_permissions(&src.shim_binary,fs::Permissions::from_mode(0o755)).unwrap();
   i.apply(&i.plan_install(&all,&src).unwrap()).unwrap();println!("CHECK update installed released copies");
 }else{
   let old=fs::read_to_string(l.opencode_plugin()).unwrap();assert!(!old.contains("body.pid = process.pid"));
   fs::write(&src.shim_binary,"#!/bin/sh\nexit 0 # refreshed\n").unwrap();assert!(i.refresh_shim(&src).unwrap());
   let after=fs::read_to_string(l.opencode_plugin()).unwrap();let p=i.plan_install(&all,&src).unwrap();i.apply(&p).unwrap();
   let new=fs::read_to_string(l.opencode_plugin()).unwrap();
   println!("CHECK update old plugin after refresh={} new after Repair={}",old==after,new.contains("body.pid = process.pid"));
   i.apply(&i.plan_disconnect(&[]).unwrap()).unwrap();
   assert_eq!(fs::read(l.claude_settings()).unwrap(),S.as_bytes());assert_eq!(fs::read(l.codex_hooks()).unwrap(),C.as_bytes());assert!(!l.opencode_plugin().exists());println!("CHECK update exact");
 }
}
#[test] fn check_repair_command(){
 let s=sandbox();s.write_settings(S.as_bytes());s.install(&[ClaudeHooks]);
 let mut v=parse(&s.read_settings());let h=&mut v["hooks"]["Stop"][1]["hooks"][0];h["command"]=json!("my-wrapper");
 s.write_settings(&serde_json::to_vec(&v).unwrap());let i=s.installer();
 let safe=!i.plan_disconnect(&[]).unwrap().manifest_final.entries.is_empty();
 let repair=i.plan_install(&[ClaudeHooks],&s.sources).unwrap();let warns=repair.files.iter().any(|f|f.note.as_deref().unwrap_or("").contains("discards"));
 i.apply(&repair).unwrap();let after=String::from_utf8(s.read_settings()).unwrap();
 println!("CHECK edited command protected on disconnect={} repair warning={} survives repair={}",safe,warns,after.contains("my-wrapper"));
 assert!(safe&&warns);
}
