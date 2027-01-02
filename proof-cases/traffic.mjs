// Use the repository's test transport and the unmodified installed plugin.
const cases={};
for(const scenario of ['parent','worker','parallel','overlap','idle','limit','doubled']){
 const {options,posts}=recorder();
 const h=await start(options);
 const sessionID=scenario==='parent'?'root':'worker';
 async function send(type,props={}){await h.event({event:{type,properties:{sessionID,...props}}});await tick();}
 await tick();
 if(scenario==='worker') await send("session.updated",{info:{id:sessionID,parentID:'root'}});
 await send("session.status",{status:{type:'busy'}});
 if(scenario==='parent'||scenario==='idle')await send('session.idle');
 if(scenario==='parallel'||scenario==='overlap'){
   await send('permission.asked',{id:'perm1'});await send('question.asked',{id:'ask2'});
   await send('question.replied',{requestID:'ask2'});await send('permission.replied',{requestID:'perm1'});
 }
 if(scenario==='doubled'){
   await send('question.asked',{id:'ask2'});await send('question.replied',{requestID:'ask2'});await send('question.asked',{id:'ask2'});
 }
 if(scenario==='limit'){
   await send("session.status",{status:{type:'retry',message:"usage limit",attempt:1,next:Date.now()+30000}});
   await send("session.status",{status:{type:'busy'}});
   await send("session.idle");
 }
 cases[scenario]=posts.map(p=>p.body);
}
console.log(JSON.stringify(cases));
