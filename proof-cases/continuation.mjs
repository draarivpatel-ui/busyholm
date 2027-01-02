import { sortAgents, helpersOf } from './ui/src/ui/model.js';
import { readFileSync } from 'node:fs';
let lost=0;
for(const s of JSON.parse(readFileSync('sidecar/worker.json','utf8'))){
 const rows=sortAgents(s.agents);
 const states=rows.flatMap(a=>[a,...helpersOf(s.agents,a.id)]).map(a=>a.state);
 console.log('CHECK worker',s.t,'core',JSON.stringify(s.agents.map(a=>a.state)),'details',JSON.stringify(states));
 if(!states.includes('working'))lost++;
}
if(lost)throw Error('Working child missing in '+lost+' Details samples');
