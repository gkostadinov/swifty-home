import {$$,esc,ICON} from '../core/util.js';
import {DEVINFO,SHARE_PEOPLE,classOf,nameOf,byTarget,isOwner,keyOfTarget,loadSharePeople} from '../core/store.js';
import {CARDS,cardOf,hasCard,iconOf,shareInner,shareDefault,personInner,personSays,wireShare} from '../cards/index.js';
import {SHEET,openSheet,roomOf} from '../ui/sheets.js';

/* ============================================================ sharing: what family members and wall displays may see and use, device by device. The owner's page; the hub enforces it, so a display or a phone is refused anything not shared with control */
/* whose levels the page shows: '' for everyone, else one family member's or one display's person id, whose own level wins over everyone's for them */
let WHO='';
const sharingSheets={
  sharing(){
    if(!isOwner())return {title:'Sharing',html:'<p class="quiet">Only the owner chooses what is shared.</p>'};
    const groups={};for(const t of Object.keys(DEVINFO).sort(byTarget)){if(!DEVINFO[t].sharing)continue;const c=classOf(t);const k=hasCard(c)?c:'';(groups[k]=groups[k]||[]).push(t)}
    const order=Object.keys(CARDS).concat(['']);
    const byName=(a,b)=>nameOf(a).localeCompare(nameOf(b),undefined,{numeric:true});
    if(WHO&&!SHARE_PEOPLE.some(p=>p.id===WHO))WHO='';
    const pick=SHARE_PEOPLE.length?`<div class="roompick sharewho" role="radiogroup" aria-label="Whose sharing">${[{id:'',name:'Everyone'}].concat(SHARE_PEOPLE).map(p=>`<button class="pill" role="radio" aria-checked="${p.id===WHO}" data-who="${esc(p.id)}">${esc(p.name)}</button>`).join('')}</div>`:'';
    const dev=t=>{const room=roomOf(keyOfTarget(t));
      return `<div class="sharedev"><div class="rowi">${ICON(iconOf(t))}<div class="t"><b>${esc(nameOf(t))}</b><small>${room?esc(room)+' · ':''}<span data-share-default>${esc(WHO?personSays(t,WHO):shareDefault(t))}</span></small></div></div><div class="share" data-share-of="${esc(t)}">${WHO?personInner(t,WHO):shareInner(t,false)}</div></div>`};
    const who=SHARE_PEOPLE.find(p=>p.id===WHO);
    const intro=who?`<p class="p2">What <b>${esc(who.name)}</b> can use. <b>Same</b> follows what everyone gets; <b>Hidden</b>, <b>See</b> or <b>Control</b> is ${who.kind==='display'?'this display’s':'their'} own, wider or narrower than everyone’s. Anything that needs your passkey stays yours.</p>`
      :`<p class="p2">What family members and wall displays can use. <b>See</b> shows them a device and how it is; <b>Control</b> also lets them use it. Anything that needs your passkey stays yours, whatever you share.${SHARE_PEOPLE.length?' Pick a person or a display above to give them their own level.':''}</p>`;
    const html=order.filter(k=>groups[k]).map(k=>`<h3 class="roomhead" style="font-size:17px">${esc(cardOf(k||null).label)}</h3><div class="sharelist">${groups[k].sort(byName).map(dev).join('')}</div>`).join('')||'<p class="quiet">No devices yet.</p>';
    return {title:'Sharing',html:`${pick}${intro}${html}`,
      mount(root){wireShare(root);const again=()=>{if(SHEET.type==='sharing')openSheet('sharing',null,{replace:true,focus:'keep'})};
        $$('[data-who]',root).forEach(b=>b.onclick=()=>{if(WHO===b.dataset.who)return;WHO=b.dataset.who;again()});
        const ids=SHARE_PEOPLE.map(p=>p.id+p.name).join();loadSharePeople().then(()=>{if(SHARE_PEOPLE.map(p=>p.id+p.name).join()!==ids)again()}).catch(()=>{})}};
  },
};

export {sharingSheets};
