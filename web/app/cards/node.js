import {$,pad,esc,ICON} from '../core/util.js';
import {VMS,CAT,DEVINFO,ROOMDATA,TGT,ENERGY,isNode,nodeData,nameOf,byTarget,isOwner,NR,stateOf,reasonOf,energyOfTarget,loadEnergy} from '../core/store.js';
import {gbText,energyOf,kwhText,moneyText} from '../core/hostdata.js';
import {row,notReportingBand,fmtDay} from '../ui/sheets.js';
import {placeRow} from '../pages/rooms.js';
import {notesBlock,wireNotes} from './index.js';

/* ============================================================ the machines a collector reports for: its own, and those it reaches.
   Each is a device of its own, and Home shows it with what runs on it and what hangs off it. Every word comes from the machine's
   own snapshot; nothing here knows a machine by name */

const num=v=>typeof v==='number'&&isFinite(v)?v:null;
const MAX_CHIPS=12;
/* the machines, in the order of the rooms they are in and their place there; one in no room comes last */
function nodeTargets(){
  const place={};ROOMDATA.forEach((r,ri)=>(r.devices||[]).forEach((d,di)=>{place[d.target]=ri*1000+di}));
  return Object.keys(DEVINFO).filter(isNode).sort((a,b)=>(place[a]??1e9)-(place[b]??1e9)||byTarget(a,b));
}
const nodeIdOf=t=>{const d=nodeData(t);return d&&d.swifty&&typeof d.swifty.node==='string'?d.swifty.node:null};
/* what kind of machine the snapshot describes */
function kindOf(d){if(!d)return 'server';const n=d.node||{};const p=d.platform||{};
  if(p.ups&&typeof p.ups==='object')return 'ups';if(n.type==='proxmox')return 'host';if(n.platform==='router')return 'router';return 'server'}
const ICONS={host:'tech',router:'cloud',ups:'power',server:'pc'};
/* healthy, degraded, offline: as the collector says, and offline when the hub cannot read it */
function health(t){const d=nodeData(t);if(!d)return 'offline';const s=(d.node&&d.node.status)||'';return s==='healthy'||s==='degraded'||s==='offline'?s:'healthy'}
const upText=s=>{s=num(s);if(s==null||s<=0)return '';const d=Math.floor(s/86400),h=Math.floor(s/3600)%24,m=Math.floor(s/60)%60;return d?`${d} d ${h} h`:h?`${h} h ${pad(m)} m`:`${m} min`};
const pct=v=>num(v)==null?null:Math.round(v)+'%';
const tempOf=d=>{const p=d&&d.power;const v=num(p&&p.cpu_temp_c)??num(d&&d.node&&d.node.summary&&d.node.summary.temperature_c);if(v!=null)return v;
  const s=(d&&Array.isArray(d.sensors)?d.sensors:[]).find(x=>x&&x.kind==='temperature'&&num(x.value)!=null);return s?s.value:null};
/* the package's power from turbostat, else the sum of the energy counter's domains, which is what a machine without turbostat has */
const wattsOf=d=>{const w=num(d&&d.power&&d.power.package_w)??num(d&&d.energy_watts);if(w!=null)return w;const e=energyOf(d);return e?e.watts:null};
const memOf=d=>{const h=(d&&d.host)||{};return {used:num(h.mem_used_bytes),total:num(h.mem_total_bytes)}};
const ups=d=>(d&&d.platform&&d.platform.ups)||null;
const minutes=s=>num(s)==null?null:Math.round(s/60)+' min';

/* ---------- what runs on a machine and what hangs off it ---------- */
const MODE_WORD={ai:'AI',default:'Default'};
const modeWord=m=>MODE_WORD[String(m||'').toLowerCase()]||(m?String(m):'');
/* the mode a host is in, when its controller reports one: from the snapshot, else from the hub's own mode device */
function modeOf(t){const d=nodeData(t);const m=d&&d.proxmox_mode;
  if(m&&typeof m==='object'&&m.mode){const busy=m.phase&&m.phase!==m.mode&&!/^(ai|default)$/i.test(m.phase);return {mode:modeWord(m.mode),want:modeWord(m.desired_mode),phase:busy?String(m.phase):'',ready:m.runtime_ready}}
  const md=modeDevice();if(md&&d&&d.swifty&&d.swifty.host&&d.swifty.host===TGT.host){const st=stateOf(md);const f=st&&(st.fields||st);if(f&&f.mode)return {mode:modeWord(f.mode),want:'',phase:f.phase&&!/^(ai|default)$/i.test(f.phase)?String(f.phase):''}}
  return null}
/* the device whose catalogue action switches a mode: an action with a `mode` parameter, on one device */
const modeDevice=()=>{const a=Object.values(CAT).find(d=>d&&/\.switch$/.test(d.id||'')&&(d.params||[]).some(p=>p.name==='mode')&&(d.targets||[]).length===1);return a&&DEVINFO[a.targets[0]]?a.targets[0]:null};
/* the hub's own computer for a guest of a machine that is the hub's host, so its page and buttons are one tap away */
function hubVm(t,g){const d=nodeData(t);if(!d||!d.swifty||!d.swifty.host||d.swifty.host!==TGT.host)return null;
  return VMS.find(v=>String(v.vmid)===String(g.id)&&(!v.host||v.host==='primary'))||null}
function guests(t){const d=nodeData(t);const raw=d&&Array.isArray(d.guests)?d.guests:[];
  return raw.filter(g=>g&&typeof g==='object'&&g.id!=null).map(g=>({id:g.id,name:String(g.name||('VM '+g.id)).slice(0,48),kind:g.type==='lxc'?'container':'VM',running:g.status==='running',status:String(g.status||''),
    cpu:num(g.cpu_pct),mem:num(g.mem_used_bytes)??num(g.mem_host_bytes),memMax:num(g.mem_assigned_bytes)??num(g.mem_total_bytes)})).sort((a,b)=>Number(a.id)-Number(b.id))}
/* the collector's other machines that hang off this one and are not shown as machines of their own, without one that is
   only an agent inside a guest already listed */
function children(t){const id=nodeIdOf(t);const d=nodeData(t);const all=d&&Array.isArray(d.nodes)?d.nodes:[];if(!id)return [];
  const mains=new Set(nodeTargets().map(nodeIdOf).filter(Boolean));const gs=guests(t).map(g=>g.name.toLowerCase().replace(/[^a-z0-9]/g,''));
  return all.filter(n=>n&&n.parent_id===id&&!mains.has(n.id)).filter(n=>{const k=String(n.name||'').toLowerCase().replace(/\bvm\b/g,'').replace(/[^a-z0-9]/g,'');return !gs.includes(k)})
    .map(n=>({id:n.id,name:String(n.name||n.id).slice(0,48),type:n.type,status:n.status||'offline'}))}
const childSheet=c=>c.type==='klipper'&&TGT.printer?'printer':null;

/* the few words under a machine's name */
function summary(t){const d=nodeData(t);if(!d)return reasonOf(t)||NR;const k=kindOf(d);const out=[];
  if(health(t)==='offline')return 'Offline';
  if(k==='ups'){const u=ups(d);if(u.on_battery)out.push('On battery');else if(u.status)out.push(String(u.status));if(num(u.charge_pct)!=null)out.push(Math.round(u.charge_pct)+'%');if(num(u.runtime_s)!=null)out.push(minutes(u.runtime_s));if(num(u.output_w)!=null)out.push(Math.round(u.output_w)+' W');return out.join(' · ')}
  const m=modeOf(t);if(m)out.push(m.phase?'Switching…':m.mode+' mode');
  const gs=guests(t);if(gs.length)out.push(gs.filter(g=>g.running).length+' of '+gs.length+' on');
  const c=pct(d.host&&d.host.cpu_pct);if(c)out.push(c);const tc=tempOf(d);if(tc!=null)out.push(Math.round(tc)+'°');
  if(!gs.length&&k!=='host'){const u=upText(d.host&&d.host.uptime_s);if(u)out.push('up '+u)}
  return out.join(' · ')||'Reporting'}

/* ---------- Home: one group per machine ---------- */
const chip=(label,on,attrs,extra)=>`<button class="mchip ${on?'on':''} ${extra||''}" ${attrs}><i class="dot"></i><span>${esc(label)}</span></button>`;
function groupHtml(t){const d=nodeData(t);const st=health(t);const name=nameOf(t);const k=kindOf(d);const words=summary(t);
  const m=modeOf(t);const md=modeDevice();
  const chips=[];
  if(m)chips.push(chip('Mode: '+(m.phase?'switching':m.mode),true,`data-sheet="${md?'device:'+esc(md):'node:'+esc(t)}" aria-label="${esc(name)} mode, ${esc(m.phase?'switching to '+(m.want||'another mode'):m.mode)}"`,'mode'+(m.phase?' busy':'')));
  for(const g of guests(t)){const v=hubVm(t,g);chips.push(chip(g.name,g.running,`data-sheet="${v?'comp:'+esc(v.id):'node:'+esc(t)}" aria-label="${esc(g.name)}, ${esc(g.kind)} ${esc(g.id)}, ${g.running?'on':'off'}"`))}
  for(const c of children(t)){const s=childSheet(c);chips.push(chip(c.name,c.status!=='offline',`data-sheet="${esc(s||'node:'+t)}" aria-label="${esc(c.name)}, ${esc(c.status)}"`,c.status==='degraded'?'warn':''))}
  const shown=chips.slice(0,MAX_CHIPS);if(chips.length>MAX_CHIPS)shown.push(`<button class="mchip more" data-sheet="node:${esc(t)}">${chips.length-MAX_CHIPS} more</button>`);
  return `<div class="g mgroup ${st}" id="t-${esc(t)}" data-key="${esc(t)}">
    <button class="mhead press" data-sheet="node:${esc(t)}" aria-label="${esc(name)}, ${esc(st==='offline'?'offline':words)}">${ICON(ICONS[k])}<span class="t"><b>${esc(name)}</b><small><i class="dot"></i>${esc(words)}</small></span><svg class="ic chev" aria-hidden="true"><use href="#i-chev"/></svg></button>
    ${shown.length?`<div class="mchips" role="group" aria-label="On ${esc(name)}">${shown.join('')}</div>`:''}</div>`}
/* Home's machines change a number every few seconds. Rebuilding a card would drop the edge light the glass keeps in its
   style and redraw its border, so the new markup is laid over the old: only text and attributes that changed are touched,
   and a node is replaced only where the shape changed. `style` is left to whoever set it */
function patchNode(a,b){
  if(a.nodeType!==b.nodeType||a.nodeName!==b.nodeName){a.replaceWith(b);return}
  if(a.nodeType===3){if(a.nodeValue!==b.nodeValue)a.nodeValue=b.nodeValue;return}
  if(a.nodeType!==1)return;
  for(const {name} of [...a.attributes])if(name!=='style'&&!b.hasAttribute(name))a.removeAttribute(name);
  for(const {name,value} of [...b.attributes])if(name!=='style'&&a.getAttribute(name)!==value)a.setAttribute(name,value);
  const ac=[...a.childNodes],bc=[...b.childNodes];
  bc.forEach((n,i)=>{if(i<ac.length)patchNode(ac[i],n);else a.appendChild(n)});
  for(let i=bc.length;i<ac.length;i++)ac[i].remove();
}
function paintMachines(el,html){if(el.dataset.h===html)return;el.dataset.h=html;const t=document.createElement('template');t.innerHTML=html;
  const old=[...el.children],next=[...t.content.children];
  /* the same machines in the same order keep their cards; anything else is drawn afresh */
  if(old.length===next.length&&old.every((o,i)=>o.id===next[i].id))old.forEach((o,i)=>patchNode(o,next[i]));else el.replaceChildren(...next)}
/* the groups Home shows, for the machines this filter lets through */
const machinesHtml=keep=>isOwner()?nodeTargets().filter(keep).map(groupHtml).join(''):'';
/* what Home no longer shows on its own because a group shows it: the host that is a machine, its computers, and its mode */
function nested(){const out=new Set();if(!isOwner())return out;
  for(const t of nodeTargets()){const d=nodeData(t);if(!d||!d.swifty||!d.swifty.host)continue;out.add(d.swifty.host);
    if(d.swifty.host===TGT.host){for(const v of VMS)if(!v.host||v.host==='primary')out.add(v.id);if(modeOf(t)){const md=modeDevice();if(md)out.add(md)}}}
  return out}

/* ---------- a machine's page ---------- */
const stat=(label,value)=>`<div class="stat"><small>${esc(label)}</small><b class="num">${esc(value==null?'—':value)}</b></div>`;
const rate=b=>{b=num(b);if(b==null)return '—';const bits=b*8;return bits>=1e9?(bits/1e9).toFixed(1)+' Gb/s':bits>=1e6?(bits/1e6).toFixed(1)+' Mb/s':bits>=1e3?Math.round(bits/1e3)+' kb/s':Math.round(bits)+' b/s'};
function bodyHtml(t){const d=nodeData(t);if(!d)return notReportingBand(reasonOf(t)||'The collector has not sent this machine’s readings.');
  const k=kindOf(d);const h=d.host||{};const n=d.node||{};const mem=memOf(d);const out=[];
  const up=upText(h.uptime_s);const addr=h.ip||(/^(127\.|localhost|\[::1\])/.test(String(n.address||''))?'':n.address)||'';
  out.push(`<p class="p2">${esc([health(t)==='healthy'?'Healthy':health(t)==='degraded'?'Degraded':'Offline',up?'up '+up:'',addr].filter(Boolean).join(' · '))}.</p>`);
  if(k==='ups'){const u=ups(d);const sens=n=>{const s=(d.sensors||[]).find(x=>x&&x.name===n);return s&&num(s.value)!=null?s.value:null};const v=sens('Input voltage');
    out.push(`<div class="stats">${stat('Battery',pct(u.charge_pct))}${stat('Runtime',minutes(u.runtime_s))}${stat('Load',pct(u.load_pct))}${stat('Output',num(u.output_w)==null?null:Math.round(u.output_w)+' W')}</div>`);
    out.push(`<div class="rows">${row(null,'Power',esc(u.on_battery?'On battery':u.online?'Mains':'Unknown'),esc(u.status||'—'))}${row(null,'Input',null,v==null?'—':Math.round(v)+' V')}${u.replace_battery?row('warn','Replace the battery','The UPS asks for a new battery.',null):''}${u.manufacturer?row(null,'Made by',null,esc(u.manufacturer)):''}</div>`)}
  else{const tc=tempOf(d),w=wattsOf(d);
    out.push(`<div class="stats">${stat('Load',pct(h.cpu_pct))}${stat(mem.total?'Memory of '+gbText(mem.total):'Memory',mem.used==null?null:gbText(mem.used))}${stat('Temperature',tc==null?null:Math.round(tc)+' °C')}${stat('Power',w==null?null:Math.round(w)+' W')}</div>`)}
  const m=modeOf(t);const md=modeDevice();
  if(m){out.push(`<h3 class="roomhead" style="font-size:17px">Mode</h3><div class="rows">${row('tech',esc(m.phase?'Switching to '+(m.want||'another mode'):m.mode+' mode'),esc(m.phase?'Now: '+m.phase:m.want&&m.want!==m.mode?'Asked for '+m.want:md?'Tap to switch between AI and Default.':'Switched on the host.'),null,md?`data-open="device:${esc(md)}"`:'')}</div>`)}
  out.push(energyHtml(t,d));
  const gs=guests(t);
  if(gs.length)out.push(`<h3 class="roomhead" style="font-size:17px">Running on it</h3><div class="rows">${gs.map(g=>{const v=hubVm(t,g);
    const small=[sentence(g.kind)+' '+g.id,g.running?(g.cpu!=null?Math.round(g.cpu)+'% load':''):'',g.running&&g.mem!=null?gbText(g.mem)+(g.memMax?' of '+gbText(g.memMax):''):''].filter(Boolean).join(' · ');
    return row(g.kind==='VM'?'pc':'build',esc(v?v.name:g.name),esc(small),esc(g.running?'On':sentence(g.status)||'Off'),v?`data-open="comp:${esc(v.id)}"`:'')}).join('')}</div>`);
  const cs=children(t);
  if(cs.length)out.push(`<h3 class="roomhead" style="font-size:17px">Connected to it</h3><div class="rows">${cs.map(c=>{const s=childSheet(c);return row(c.type==='klipper'?'printer':'tech',esc(c.name),null,esc(sentence(c.status)),s?`data-open="${esc(s)}"`:'')}).join('')}</div>`);
  const ifs=(d.platform&&Array.isArray(d.platform.interfaces)?d.platform.interfaces:[]).filter(i=>i&&i.status==='up'&&(num(i.rx_bps)||num(i.tx_bps)));
  if(ifs.length&&k!=='host')out.push(`<h3 class="roomhead" style="font-size:17px">Network</h3><div class="rows">${ifs.slice(0,10).map(i=>row(null,esc(i.name||i.id),num(i.speed_mbps)?esc(Math.round(i.speed_mbps)+' Mb/s link'):null,esc('↓ '+rate(i.rx_bps)+' · ↑ '+rate(i.tx_bps)))).join('')}</div>`);
  if(k==='server'||k==='router'){const ss=(d.sensors||[]).filter(s=>s&&num(s.value)!=null).slice(0,12);if(ss.length)out.push(`<h3 class="roomhead" style="font-size:17px">Sensors</h3><div class="rows">${ss.map(s=>row(null,esc(s.name),null,esc(Math.round(s.value*10)/10+(s.unit?' '+s.unit:'')))).join('')}</div>`)}
  if(d.swifty&&d.swifty.host&&d.swifty.host===TGT.host)out.push(`<div class="rows">${row('history','Threads, history and restart','The host’s own page',null,'data-open="host"')}</div>`);
  return out.join('')}
const sentence=s=>{s=String(s||'');return s.charAt(0).toUpperCase()+s.slice(1)};
/* the machine's energy counter, and what it has cost: the hub keeps a ledger for each machine and prices it at the tariff */
const SCOPE={components:'CPU and other parts it can measure, not the whole machine at the wall',wall:'At the wall'};
function energyHtml(t,d){const e=energyOf(d);if(!e)return '';
  const led=energyOfTarget(t);const tf=ENERGY.tariff;
  const rows=[row(null,esc(e.since!=null?'Energy since '+fmtDay(e.since):'Energy used'),esc(SCOPE[e.scope]||''),esc(kwhText(e.kwh)))];
  if(e.domains.length>1)for(const x of e.domains)rows.push(row(null,esc(x.label),x.watts!=null?esc(Math.round(x.watts*10)/10+' W now'):null,esc(kwhText(x.kwh))));
  if(tf){const priced=!!led&&led.cost!=null;const cur=tf.currency;
    const note=priced?'An estimate.'+(led.backfilled_kwh>0?' Includes '+kwhText(led.backfilled_kwh)+' used before it was first priced, at the day price.':''):'Counted from the next reading.';
    rows.push(row(null,'Cost',esc(note),priced?esc(moneyText(led.cost,cur)):'—'));
    if(priced&&tf.night!=null)rows.push(row(null,'By day',esc(kwhText(led.kwh_day)),esc(moneyText(led.cost_day,cur))),row(null,'At night',esc(kwhText(led.kwh_night)),esc(moneyText(led.cost_night,cur))))}
  else if(TGT.host)rows.push(row(null,'Cost','Set an electricity price under Energy on the host’s page to see one.','—'));
  return `<h3 class="roomhead" style="font-size:17px">Energy</h3><div class="rows">${rows.join('')}</div>`}
const nodeSheets={
  node(t){if(!t||!DEVINFO[t])return {title:'Machine',html:'<p class="quiet">That machine is not on the list any more.</p>'};
    const html=`<div id="nd-body">${bodyHtml(t)}</div>${notesBlock(t)}${placeRow(t)}`;
    return {title:nameOf(t),html,mount(root){wireNotes(root);$('#nd-body',root).dataset.h=bodyHtml(t)},
      update(){const root=$('#sbody');const b=$('#nd-body',root);if(!b)return;if(isOwner()&&Date.now()-ENERGY.at>30e3){ENERGY.at=Date.now();loadEnergy()}const h=bodyHtml(t);if(b.dataset.h!==h){b.innerHTML=h;b.dataset.h=h}}}},
};

export {nodeTargets,machinesHtml,paintMachines,nested,summary,nodeSheets};
