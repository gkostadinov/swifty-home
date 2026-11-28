import {$,$$,esc,ICON} from '../core/util.js';
import {DEVINFO,LAST,NOTES,TGT,isNode,classOf,nameOf,byTarget,isOwner,NR,stateOf,reasonOf,usable,keyOfTarget,loadNotes,saveNotes,SHARE_LEVELS,SHARE_FULL,SHARE_PEOPLE,hasCap,saveSharing} from '../core/store.js';
import {toast} from '../ui/toast.js';
import {row,roomOf} from '../ui/sheets.js';

/* ============================================================ cards: a device's class picks its card, and its capabilities pick the controls on it */
/* nothing here knows a target, a vendor or a host: a class names its card, and the card's page takes the device's target */
const CARDS={
  light:{label:'Lights',one:'Light',icon:'bulb',sheet:()=>'lights'},
  bridge:{label:'Bridges',one:'Bridge',icon:'tech',sheet:t=>'service:'+t},
  plug:{label:'Sockets',one:'Socket',icon:'usb',sheet:t=>'plug:'+t},
  aircon:{label:'Air conditioning',one:'Air conditioner',icon:'snow',sheet:t=>'ac:'+t},
  speaker:{label:'Speakers',one:'Speaker',icon:'speaker',sheet:t=>t===TGT.speaker?'music':'device:'+t},
  tv:{label:'TVs',one:'TV',icon:'tv',sheet:t=>t===TGT.tv?'music':'device:'+t},
  feeder:{label:'Feeders',one:'Feeder',icon:'paw',sheet:t=>t===TGT.feeder?'pets':'device:'+t},
  litter:{label:'Litter boxes',one:'Litter box',icon:'paw',sheet:t=>t===TGT.litter?'pets':'device:'+t},
  printer:{label:'Printers',one:'Printer',icon:'printer',sheet:t=>t===TGT.printer?'printer':'device:'+t},
  vm:{label:'Computers',one:'Computer',icon:'pc',sheet:t=>'comp:'+t},
  host:{label:'Hosts',one:'Host',icon:'tech',sheet:t=>'host:'+t},
  router:{label:'Routers',one:'Router',icon:'tech',sheet:t=>'router:'+t},
  camera:{label:'Cameras',one:'Camera',icon:'camera',sheet:t=>t===TGT.camera?'camera':'service:'+t},
  service:{label:'Services',one:'Service',icon:'tech',sheet:t=>'service:'+t},
  telemetry:{label:'Readings',one:'Telemetry',icon:'tech',sheet:t=>isNode(t)?'node:'+t:'telemetry:'+t},
};
/* any class this page has no card for, today's `other` and whatever a later plugin brings */
const GENERIC={label:'Other devices',one:'Device',icon:'tech',sheet:t=>'device:'+t};
const cardOf=cls=>CARDS[cls]||GENERIC;
const hasCard=cls=>Object.prototype.hasOwnProperty.call(CARDS,cls);
const cardSheet=t=>cardOf(classOf(t)).sheet(t);
const iconOf=t=>cardOf(classOf(t)).icon;

/* ---------- what a device says, in a few words, whatever its class ---------- */
const sentence=v=>{const s=String(v);return s.charAt(0).toUpperCase()+s.slice(1)};
const fieldName=k=>sentence(String(k).replace(/_/g,' '));
const scalar=v=>v===null||['string','number','boolean'].includes(typeof v);
const shown=v=>typeof v==='boolean'?(v?'Yes':'No'):typeof v==='number'?String(Math.round(v*100)/100):String(v);
/* the readings of a state, as label and value: a custom state's fields, or every plain value of a known one */
function readings(st){if(!st)return [];const src=st.kind==='custom'?(st.fields||{}):st.kind==='telemetry'?(st.data||{}):st;
  return Object.entries(src).filter(([k,v])=>k!=='kind'&&scalar(v)).map(([k,v])=>[fieldName(k),v==null?'—':shown(v)])}
function deviceWord(t){
  if(!usable(t))return (DEVINFO[t]||{}).reason||'Not available';const st=stateOf(t);if(!st)return reasonOf(t)||NR;
  switch(st.kind){
    case 'light':return st.on?'On at '+st.bri+'%':'Off';
    case 'plug':case 'tv':return st.on?'On':'Off';
    case 'aircon':return st.on?'On'+(st.target!=null?' at '+st.target+'°':''):'Off';
    case 'speaker':return st.mute?'Muted':'Volume '+st.vol;
    case 'feeder':return st.portions+' portions today';
    case 'litter':return st.busy?'Cleaning':'Idle';
    case 'printer':return sentence(st.state);
    case 'vm':return st.state==='running'?'On':'Off';
    case 'host':return st.up?'Up':'Down';
    case 'router':return st.wireguard_up?'Tunnel up':'Tunnel down';
    case 'camera':return st.streaming?'Answering':'Not answering';
    case 'bridge':case 'service':return st.reachable?'Answering':'Not answering';
    case 'telemetry':return 'Reporting';
    default:{const r=readings(st);return r.length?r.slice(0,2).map(([k,v])=>k+' '+v).join(' · '):'Reporting'}
  }
}

/* ---------- the owner's notes: shown on the device's page, and wherever an action on it asks to be confirmed ---------- */
const MAX_NOTES=8,MAX_NOTE=200;
function notesInner(t){const n=NOTES[t];
  if(n===undefined)return '<p class="quiet">Loading…</p>';
  return `${n.length?`<ul class="notelist">${n.map(l=>`<li>${ICON('pencil')}<span>${esc(l)}</span></li>`).join('')}</ul>`:'<p class="quiet">No notes yet. A note shows wherever an action on this device asks you to confirm.</p>'}
    <div class="acts" data-notes-acts><button class="pill" data-notes-edit>${ICON('pencil')}${n.length?'Edit notes':'Add a note'}</button></div>
    <div data-notes-editor hidden><textarea class="field notesed" rows="4" aria-label="Notes, one per line" spellcheck="true">${esc(n.join('\n'))}</textarea><p class="p2">One note per line, at most ${MAX_NOTES}. Only you see them.</p><div class="acts"><button class="btn primary" data-notes-save>Save</button><button class="btn" data-notes-cancel>Cancel</button></div></div>`}
/* a page about two devices names whose notes each block holds. The owner's sharing of the device comes with them */
const notesBlock=(t,whose)=>!isOwner()||!t?'':`<h3 class="roomhead" style="font-size:17px">${whose?'Notes on the '+esc(whose):'Notes'}</h3><div class="notes" data-notes="${esc(t)}">${notesInner(t)}</div>${shareBlock(t,whose)}`;

/* ---------- sharing: how far family members and wall displays may use a device. Only the owner chooses, here or on the Sharing page; the hub enforces it ---------- */
const SHARE_SAYS={hidden:'Only you see it.',see:'Family and wall displays see it and how it is, and can’t change it.',control:'Family and wall displays see it and can use it. Anything that needs your passkey stays yours.'};
const SHARE_DONE={hidden:'Hidden from family and displays.',see:'Family and displays can see it.',control:'Family and displays can use it.'};
const shareWord=v=>(SHARE_LEVELS.concat([SHARE_FULL]).find(([k])=>k===v)||[v,v])[1];
/* the levels one person can get for a device: full only where its integration added actions of its own */
const personLevels=t=>hasCap(t,'custom')?SHARE_LEVELS.concat([SHARE_FULL]):SHARE_LEVELS;
function shareSays(t){const d=DEVINFO[t]||{};return (SHARE_SAYS[d.sharing]||'')+(d.sharing&&d.sharing===d.sharing_default?' That is the default for this kind of device.':'')}
/* the three levels as one control; with says, the line under it that says what the level means */
function shareInner(t,says){const d=DEVINFO[t];if(!d||!d.sharing)return '';
  return `<div class="segc" role="group" aria-label="Sharing of ${esc(nameOf(t))}">${SHARE_LEVELS.map(([v,l])=>`<button data-share="${v}" aria-pressed="${v===d.sharing}">${l}</button>`).join('')}</div>${says?`<p class="p2" data-share-says>${esc(shareSays(t))}</p>`:''}`}
/* one person's own level for a device ('' when they have none and follow everyone's), and what that means for them */
const ownOf=(t,p)=>((DEVINFO[t]||{}).sharing_by_person||{})[p]||'';
const sameAs=t=>'Same as everyone ('+shareWord((DEVINFO[t]||{}).sharing).toLowerCase()+')';
function personSays(t,p){const own=ownOf(t,p);return own?'Their own: '+shareWord(own).toLowerCase()+' · everyone: '+shareWord((DEVINFO[t]||{}).sharing).toLowerCase():sameAs(t)}
/* a menu per family member and paired display: the same as everyone, or a level of their own, wider or narrower */
function peopleInner(t){if(!SHARE_PEOPLE.length)return '';
  return `<p class="p2">Each person and display can also have a level of their own.${hasCap(t,'custom')?' <b>Full</b> also lets them use what its integration added, such as switching a mode, when it takes a tap rather than your passkey.':''}</p><div class="sharepeople">${SHARE_PEOPLE.map(p=>`<label class="shareperson"><span class="t"><b>${esc(p.name)}</b><small>${p.kind==='display'?'display':'family'}</small></span><select class="field" data-share-person="${esc(p.id)}" aria-label="Sharing of ${esc(nameOf(t))} with ${esc(p.name)}"><option value="">${esc(sameAs(t))}</option>${personLevels(t).map(([v,l])=>`<option value="${v}"${ownOf(t,p.id)===v?' selected':''}>${l}</option>`).join('')}</select></label>`).join('')}</div>`}
/* one person's level as one control on the Sharing page: the same as everyone, or one of the three */
function personInner(t,p){const d=DEVINFO[t];if(!d||!d.sharing)return '';const own=ownOf(t,p);
  return `<div class="segc" role="group" aria-label="Sharing of ${esc(nameOf(t))}">${[['','Same']].concat(personLevels(t)).map(([v,l])=>`<button data-pshare="${v}" data-pshare-who="${esc(p)}" aria-pressed="${v===own}">${l}</button>`).join('')}</div>`}
const shareBlock=(t,whose)=>!isOwner()||!t||!DEVINFO[t]||!DEVINFO[t].sharing?'':`<h3 class="roomhead" style="font-size:17px">${whose?'Sharing of the '+esc(whose):'Shared with family and displays'}</h3><div class="share" data-share-of="${esc(t)}">${shareInner(t,true)}<div data-share-people>${peopleInner(t)}</div></div>`;
/* under a device's name on the Sharing page: whether the owner changed it, and from what, and how many have a level of their own */
function shareDefault(t){const d=DEVINFO[t]||{};const own=Object.keys(d.sharing_by_person||{}).length;
  return (d.sharing===d.sharing_default?'Default':'Changed from '+shareWord(d.sharing_default).toLowerCase())+(own?' · '+own+' with their own':'')}
function wireShare(root){
  $$('[data-share-of]',root).forEach(box=>{const t=box.dataset.shareOf;const btns=$$('[data-share]',box);
    const paint=v=>btns.forEach(x=>x.setAttribute('aria-pressed',String(x.dataset.share===v)));
    btns.forEach(b=>b.onclick=async()=>{const d=DEVINFO[t];const lv=b.dataset.share;if(!d||d.sharing===lv)return;const was=d.sharing;
      paint(lv);btns.forEach(x=>x.disabled=true);
      try{await saveSharing(t,lv);toast(SHARE_DONE[lv]||'Saved.','ok')}catch(err){paint(was);toast(err.message,'fail')}
      finally{btns.forEach(x=>x.disabled=false);const says=$('[data-share-says]',box);if(says)says.textContent=shareSays(t);const def=box.parentNode&&$('[data-share-default]',box.parentNode);if(def)def.textContent=shareDefault(t);const ppl=$('[data-share-people]',box);if(ppl){ppl.innerHTML=peopleInner(t);wirePeople()}}});
    /* each person's menu on a device's page */
    const wirePeople=()=>$$('[data-share-person]',box).forEach(sel=>sel.onchange=async()=>{const p=sel.dataset.sharePerson;const was=ownOf(t,p);const lv=sel.value;sel.disabled=true;
      try{await saveSharing(t,lv||null,p);toast(lv?'Their own level: '+shareWord(lv).toLowerCase()+'.':'Same as everyone now.','ok')}catch(err){sel.value=was;toast(err.message,'fail')}
      finally{sel.disabled=false;const def=box.parentNode&&$('[data-share-default]',box.parentNode);if(def)def.textContent=shareDefault(t)}});
    wirePeople();
    /* one person's control on the Sharing page */
    const pbtns=$$('[data-pshare]',box);
    pbtns.forEach(b=>b.onclick=async()=>{const p=b.dataset.pshareWho;const lv=b.dataset.pshare;const was=ownOf(t,p);if(lv===was)return;
      const paintP=v=>pbtns.forEach(x=>x.setAttribute('aria-pressed',String(x.dataset.pshare===v)));paintP(lv);pbtns.forEach(x=>x.disabled=true);
      try{await saveSharing(t,lv||null,p);toast(lv?'Their own level: '+shareWord(lv).toLowerCase()+'.':'Same as everyone now.','ok')}catch(err){paintP(was);toast(err.message,'fail')}
      finally{pbtns.forEach(x=>x.disabled=false);const def=box.parentNode&&$('[data-share-default]',box.parentNode);if(def)def.textContent=personSays(t,p)}});
  });
}
function wireNotes(root){
  $$('[data-notes]',root).forEach(box=>{const t=box.dataset.notes;
    const paint=()=>{if(!box.isConnected)return;box.innerHTML=notesInner(t);wire()};
    const wire=()=>{const ed=$('[data-notes-editor]',box),ac=$('[data-notes-acts]',box);const edit=$('[data-notes-edit]',box);if(!edit)return;
      edit.onclick=()=>{ed.hidden=false;ac.hidden=true;const ta=$('textarea',ed);ta.focus()};
      $('[data-notes-cancel]',box).onclick=paint;
      $('[data-notes-save]',box).onclick=async e=>{const b=e.currentTarget;const lines=$('textarea',ed).value.split('\n').map(l=>l.trim()).filter(Boolean);
        if(lines.length>MAX_NOTES){toast('At most '+MAX_NOTES+' notes.','');return}if(lines.some(l=>l.length>MAX_NOTE)){toast('A note can be at most '+MAX_NOTE+' characters.','');return}
        b.disabled=true;try{await saveNotes(t,lines);toast('Notes saved.','ok');paint()}catch(err){b.disabled=false;toast(err.message,'fail')}}};
    if(NOTES[t]===undefined)loadNotes(t).then(paint);else wire()});
  wireShare(root);
}

/* ---------- every device, by kind: the way to any device's page, including those Home does not show ---------- */
const cardsSheets={
  devices(){
    const groups={};for(const t of Object.keys(DEVINFO).sort(byTarget)){const c=classOf(t);const k=hasCard(c)?c:'';(groups[k]=groups[k]||[]).push(t)}
    const order=Object.keys(CARDS).concat(['']);
    const line=t=>{const room=roomOf(keyOfTarget(t));return row(iconOf(t),esc(nameOf(t)),esc(deviceWord(t)+(room?' · '+room:'')),null,`data-open="${esc(cardSheet(t))}"`)};
    const html=order.filter(k=>groups[k]).map(k=>`<h3 class="roomhead" style="font-size:17px">${esc(cardOf(k||null).label)}</h3><div class="rows">${groups[k].sort((a,b)=>nameOf(a).localeCompare(nameOf(b),undefined,{numeric:true})).map(line).join('')}</div>`).join('')||'<p class="quiet">No devices yet.'+(isOwner()?' Add an integration to bring some in.':'')+'</p>';
    return {title:'Devices',html:`<p class="p2">Every device you can use, by kind. Tap one for its page.</p>${html}`};
  },
};

export {CARDS,GENERIC,cardOf,hasCard,cardSheet,iconOf,sentence,fieldName,readings,deviceWord,notesBlock,wireNotes,shareInner,shareDefault,personInner,personSays,wireShare,cardsSheets};
