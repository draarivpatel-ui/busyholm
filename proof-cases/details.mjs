import {start,DEFAULT_SETTINGS,CONNECT,rendered} from '../harness.mjs';
import {SCENARIOS} from '../../src/ui/scenarios.js';
const h=await start();
try {
 for(const width of [320,360,420,440,560]) {
  const s=structuredClone(SCENARIOS.attention);
  const names=['架橋'.repeat(36),'مستودع'.repeat(15),'אפליקציה'.repeat(12),'M'.repeat(116),'ابتكار-開発-מערכת'.repeat(6),'Schönes-Projekt'];
  s.demo=false;s.agents=Array.from({length:64},(_,i)=>({...s.agents[i%5],id:(100+i).toString(16).padStart(32,'0'),ordinal:i+1,project_label:names[i%6]+i}));
  s.attention.needs_you=s.agents.filter(x=>x.state==='needs_you').length;
  const apps=Object.fromEntries(s.agents.map(a=>[a.id,'Terminal']));
  const settings={...DEFAULT_SETTINGS,privacy:{...DEFAULT_SETTINGS.privacy,project_names:true}};
  const p=await h.page({snapshot:s,apps,settings,connect:CONNECT,surface:'details'},{viewport:{width,height:320},locale:'ar-EG'});
  await p.goto(h.base+'details.html');await rendered(p,s.t);
  await p.waitForFunction(()=>document.querySelectorAll('.go-btn').length===64,null,{timeout:5000});
  await p.evaluate(()=>document.fonts.ready);
  const m=await p.evaluate(()=>{
    const rows=[...document.querySelectorAll('.d-row')],r=x=>x.getBoundingClientRect();
    let clipped=0,overlap=0,hidden=0,out=0;
    for(let [i,row] of rows.entries()) {
      if(i&&r(row).top<r(rows[i-1]).bottom-1)overlap++;
      for(let sel of ['.primary','.secondary','.agent-state span','.agent-extra']){
        let el=row.querySelector(sel);if(!el)continue;
        let range=document.createRange();range.selectNodeContents(el);
        if([...range.getClientRects()].some(z=>z.left<r(row).left-1||z.right>r(row).right+1||z.right>r(row.querySelector('.agent-copy')).right+1))clipped++;
      }
      const b=row.querySelector('.go-btn');b.scrollIntoView({block:'center'});let z=r(b);
      if(!b.contains(document.elementFromPoint(z.x+z.width/2,z.y+z.height/2)))hidden++;
      if(z.right>innerWidth||z.left<0)out++;
    }
    return {rows:rows.length,overlap,clipped,hidden,out,docWidth:document.documentElement.scrollWidth};
  });
  await p.locator('.d-row').first().focus(); await p.keyboard.press('End');await p.keyboard.press('Enter');
  let nav=await p.evaluate(()=>{const a=document.activeElement;return {last:a===document.querySelector('.d-row:last-child'),called:window.__fake.calls.some(c=>c.cmd==='bh_go_to_agent'&&c.args.agent===a.dataset.agent)}});
  console.log('CHECK details',width,JSON.stringify({...m,...nav,errors:p.errors}));
  await p.ctx.close();
 }
} finally {await h.close();}
