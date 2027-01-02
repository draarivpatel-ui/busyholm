import { WorldModel } from './world/renderer/src/model.ts';
import { sortAgents,acceptSnapshot } from './ui/src/ui/model.js';
import {readFileSync} from 'node:fs';
let n=0,world,current,stats;
for(const row of readFileSync('collector/trace.jsonl','utf8').trim().split('\n')){
 const t=JSON.parse(row);
 if(n!==t.n){
  if(stats)console.log('CHECK surfaces',JSON.stringify(stats));
  n=t.n;stats={n,steps:0,stripMismatch:0,detailsMismatch:0};current=null;
  world=new WorldModel({surface:'strip',seed:4,reducedMotion:true,species:{},hemisphere:'north',skyMode:'clock_only',date:()=>new Date(t.now),pxPerUnit:1});
 }
 for(const o of t.out){
  if(o.type==='snapshot'){world.setSnapshot(o.data,t.mono/1000);if(acceptSnapshot(current,o.data,t.now))current=o.data;}
  if(o.type==='moment')world.pushMoment(o.data,t.mono/1000);
 }
 const waiting=Object.keys(t.truth).filter(id=>t.truth[id]==='needs_you').sort();
 const actual=world.waiting().map(a=>a.id).sort();
 if(waiting.join()!==actual.join()){
   stats.stripMismatch++;stats.first??={phase:t.phase,kind:t.kind,want:waiting.length,got:actual.length};
 }
 const rows=sortAgents(current.agents);
 if(rows.length!==Object.keys(t.truth).length||rows.some(a=>t.truth[a.id]!==a.state))stats.detailsMismatch++;
 stats.steps++;
}
console.log('CHECK surfaces',JSON.stringify(stats));
