import {esc,ICON} from '../core/util.js';
import {DEVINFO,classOf,nameOf,byTarget,isOwner,keyOfTarget} from '../core/store.js';
import {CARDS,cardOf,hasCard,iconOf,shareInner,shareDefault,wireShare} from '../cards/index.js';
import {roomOf} from '../ui/sheets.js';

/* ============================================================ sharing: what family members and wall displays may see and use, device by device. The owner's page; the hub enforces it, so a display or a phone is refused anything not shared with control */
const sharingSheets={
  sharing(){
    if(!isOwner())return {title:'Sharing',html:'<p class="quiet">Only the owner chooses what is shared.</p>'};
    const groups={};for(const t of Object.keys(DEVINFO).sort(byTarget)){if(!DEVINFO[t].sharing)continue;const c=classOf(t);const k=hasCard(c)?c:'';(groups[k]=groups[k]||[]).push(t)}
    const order=Object.keys(CARDS).concat(['']);
    const byName=(a,b)=>nameOf(a).localeCompare(nameOf(b),undefined,{numeric:true});
    const dev=t=>{const room=roomOf(keyOfTarget(t));
      return `<div class="sharedev"><div class="rowi">${ICON(iconOf(t))}<div class="t"><b>${esc(nameOf(t))}</b><small>${room?esc(room)+' · ':''}<span data-share-default>${esc(shareDefault(t))}</span></small></div></div><div class="share" data-share-of="${esc(t)}">${shareInner(t,false)}</div></div>`};
    const html=order.filter(k=>groups[k]).map(k=>`<h3 class="roomhead" style="font-size:17px">${esc(cardOf(k||null).label)}</h3><div class="sharelist">${groups[k].sort(byName).map(dev).join('')}</div>`).join('')||'<p class="quiet">No devices yet.</p>';
    return {title:'Sharing',html:`<p class="p2">What family members and wall displays can use. <b>See</b> shows them a device and how it is; <b>Control</b> also lets them use it. Anything that needs your passkey stays yours, whatever you share.</p>${html}`,
      mount(root){wireShare(root)}};
  },
};

export {sharingSheets};
