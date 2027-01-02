import { WorldModel } from './world/renderer/src/model.ts';
import { sortAgents,acceptSnapshot } from './ui/src/ui/model.js';
import {readFileSync} from 'node:fs';
let prev,world,current;
for(const line of readFileSync('collector/short.jsonl','utf8').trim().split('\n')){
 const t=JSON.parse(line);
 if(prev!==t.case){
  prev=t.case;current=null;
  world=new WorldModel({surface:'strip',seed:4,reducedMotion:true,species:{},hemisphere:'north',skyMode:'clock_only',date:()=>new Date(t.now),pxPerUnit:1});
 }
 for(const o of t.out){
  if(o.type==='snapshot'){world.setSnapshot(o.data,t.mono/1000);if(acceptSnapshot(current,o.data,t.now))current=o.data;}
  if(o.type==='moment')world.pushMoment(o.data,t.mono/1000);
 }
 if(prev!=='capacity'||t.kind==='needs_answer'||t.kind==='heartbeat')
  console.log('CHECK short',prev,t.mono,t.kind,'core',t.count,'strip',world.waiting().length,'details',sortAgents(current.agents).filter(a=>a.state==='needs_you').length);
}
