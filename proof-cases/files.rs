mod common;
use common::*;
use busyholm_installer::{Component::*,Installer};
use std::{fs,os::unix::fs::{symlink,PermissionsExt},sync::{Barrier,Arc}};
use serde_json::json;
const S:&str="{\r\n\t\"env\":{\"EXAMPLE\":\"synthetic-only\"},\r\n\t\"statusLine\":{\"padding\":1,\"command\":\"printf hello\",\"type\":\"command\"},\r\n\t\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"echo mine\"}]}]}\r\n}";
const C:&str="{\t\"hooks\" : { \"SessionStart\" : [ ], \"Stop\" : [{\"hooks\":[{\"type\":\"command\",\"command\":\"echo mine\"}]}] } }";
#[test] fn byte_matrix(){
 let mut total=0;
 for text in [S,"{  }","\u{feff}{\n\t\"hooks\":{\n\t\t\"Stop\":[ \t ]\n\t}\n}", "{\"name\":\"日本語\"   }", "", "  \t\r\n",C] {
  for seq in 0..4 {
   let s=sandbox(); s.write_settings(text.as_bytes());
   let hooks=s.layout.codex_hooks();fs::write(&hooks,C).unwrap();
   let cfg=s.layout.codex_config();fs::write(&cfg,"# keep\n[features]\nhooks = true").unwrap();
   let plugin=s.layout.opencode_plugin();fs::create_dir_all(plugin.parent().unwrap()).unwrap();
   let other=plugin.with_file_name("mine.js");fs::write(&other,"export const myPlugin = () => ({})").unwrap();
   let oc=s.layout.opencode_dir.join("opencode.jsonc");fs::write(&oc,"{// keep\n\"plugin\": []}").unwrap();
   if seq==1 {s.install(&[ClaudeHooks]);} if seq==2 {s.install(&[ClaudeStatusline]);}
   let all=[ClaudeHooks,ClaudeStatusline,CodexHooks,OpencodePlugin];s.install(&all);s.install(&all);
   let mut src=s.sources.clone();src.opencode_plugin.push_str("\n// next version\n");fs::write(&src.shim_binary,"#!/bin/sh\nexit 0 # new\n").unwrap();
   let i=s.installer(); i.refresh_shim(&src).unwrap(); i.apply(&i.plan_install(&all,&src).unwrap()).unwrap();
   assert!(fs::read_to_string(&plugin).unwrap().contains("next version"));
   if seq==1 {s.disconnect(&[ClaudeHooks]);} if seq==2 {s.disconnect(&[ClaudeStatusline]);}
   if seq==3 {s.disconnect(&[CodexHooks,OpencodePlugin]);}
   s.disconnect(&[]);
   assert_eq!(s.read_settings(),text.as_bytes(),"seq {seq}");assert_eq!(fs::read(&hooks).unwrap(),C.as_bytes());
   assert_eq!(fs::read_to_string(&cfg).unwrap(),"# keep\n[features]\nhooks = true");
   assert_eq!(fs::read_to_string(&oc).unwrap(),"{// keep\n\"plugin\": []}");assert_eq!(fs::read_to_string(&other).unwrap(),"export const myPlugin = () => ({})");assert!(!plugin.exists());total+=1;
  }
 }
 println!("CHECK exact matrix {total}");
}
#[test] fn user_status_setting(){
 for before in [true,false] {
  let s=sandbox();s.write_settings(if before {S.as_bytes()} else {b"{}"});s.install(&[ClaudeStatusline]);
  let mut v=parse(&s.read_settings());v["statusLine"]["padding"]=json!(3);s.write_settings(&serde_json::to_vec(&v).unwrap());
  let p=s.disconnect(&[]);let after=parse(&s.read_settings());println!("CHECK status before={before} remains={} notes={:?}",after["statusLine"]["padding"],p.notes);
  assert_eq!(after["statusLine"]["padding"],3);
 }
}
#[test] fn edited_delete(){
 let s=sandbox();s.write_settings(S.as_bytes());s.install(&[ClaudeHooks,ClaudeStatusline]);
 let mut v=parse(&s.read_settings());v["hooks"]["Stop"][1]["hooks"][0]["timeout"]=json!(27);s.write_settings(&serde_json::to_vec(&v).unwrap());
 let i=s.installer();let p=i.plan_disconnect(&[]).unwrap();let blocks=!p.manifest_final.entries.is_empty();
 println!("CHECK delete edited timeout blocks={blocks} notes={:?}",p.notes);
 if !blocks {i.apply(&p).unwrap();println!("CHECK delete edited timeout surviving stop groups={}",parse(&s.read_settings())["hooks"]["Stop"].as_array().unwrap().len());}
 assert!(blocks);
}
#[test] fn original_backup(){
 let s=sandbox();s.write_settings(S.as_bytes());s.install(&[ClaudeHooks]);
 let raw=fs::read(s.layout.backups_dir().join(format!("{}.bak",sha(S.as_bytes())))).unwrap();
 let m=fs::read_to_string(s.layout.manifest_path()).unwrap();
 println!("CHECK saved full synthetic config={} absolute settings path={}",raw==S.as_bytes(),m.contains(s.settings().to_str().unwrap()));assert_eq!(raw,S.as_bytes());
}
#[test] fn refusals(){
 for c in [ClaudeHooks,CodexHooks,OpencodePlugin] {
  for mode in 0..4 {
   let s=sandbox();let f=s.layout.path_of(c);fs::create_dir_all(f.parent().unwrap()).unwrap();let i=s.installer();
   let dest=s.tmp.path().join("mine");fs::write(&dest,C).unwrap();
   if mode==0 {symlink(&dest,&f).unwrap();assert!(i.plan_install(&[c],&s.sources).is_err());assert!(f.is_symlink());assert_eq!(fs::read_to_string(&dest).unwrap(),C);continue;}
   if c!=OpencodePlugin {fs::write(&f,C).unwrap();}
   if mode==1 && c==OpencodePlugin {fs::write(&f,"mine").unwrap();assert!(i.plan_install(&[c],&s.sources).is_err());continue;}
   let p=i.plan_install(&[c],&s.sources).unwrap();
   if mode==1 {fs::set_permissions(&f,fs::Permissions::from_mode(0o444)).unwrap();} else if mode==2 {fs::write(&f,"{}").unwrap();} else {if f.exists(){fs::remove_file(&f).unwrap();}symlink(&dest,&f).unwrap();}
   assert!(i.apply(&p).is_err());assert_eq!(fs::read_to_string(&f).unwrap(),if mode==2 {"{}"}else{C});assert_eq!(fs::read_to_string(&dest).unwrap(),C);
  }
 }
 println!("CHECK link readonly changes foreign passed");
}
#[test] fn simultaneous(){
 let mut both=0;let mut lost=0;let mut stale=0;
 for _ in 0..24 {
  let s=sandbox();s.write_settings(S.as_bytes());fs::write(s.layout.codex_hooks(),C).unwrap();s.install(&[OpencodePlugin]);
  let i=s.installer();let a=i.plan_install(&[ClaudeHooks,ClaudeStatusline],&s.sources).unwrap();let b=i.plan_install(&[CodexHooks],&s.sources).unwrap();
  let gate=Arc::new(Barrier::new(2));let hs=[a,b].map(|plan|{let layout=s.layout.clone();let g=gate.clone();std::thread::spawn(move||{let i=Installer::new(layout);g.wait();i.apply(&plan).is_ok()})});
  let result=hs.map(|h|h.join().unwrap());if result==[true,true]{both+=1;let m=s.manifest();if m.entries.len()!=5 {lost+=1;}
    s.disconnect(&[]);if s.read_settings()!=S.as_bytes()||fs::read_to_string(s.layout.codex_hooks()).unwrap()!=C{stale+=1;}
  }
 }
 println!("CHECK 24 concurrent both_ok={both} lost_records={lost} leftovers={stale}");assert_eq!(stale,0);
}
#[test] fn repair_shared(){
 let s=sandbox();s.write_settings(S.as_bytes());s.install(&[ClaudeHooks]);
 let mut v=parse(&s.read_settings());v["hooks"]["Stop"][1]["hooks"].as_array_mut().unwrap().push(json!({"type":"command","command":"echo custom"}));
 v["hooks"].as_object_mut().unwrap().remove("SessionEnd");s.write_settings(&serde_json::to_vec(&v).unwrap());
 s.install(&[ClaudeHooks]);s.disconnect(&[]);let after=parse(&s.read_settings());assert_eq!(after["hooks"]["Stop"][1]["hooks"][0]["command"],"echo custom");println!("CHECK shared group repaired");
}
