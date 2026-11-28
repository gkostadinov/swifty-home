import {$,$$,esc,ICON} from '../core/util.js';
import {ApiErr,api,enc,passkeyCreate,passkeyWords} from '../core/api.js';
import {PASSKEYS,DISPLAYS,loadPasskeys,loadDisplays} from '../core/store.js';
import {toast} from '../ui/toast.js';
import {A,ACT} from '../core/catalog.js';
import {armGuard} from '../core/guards.js';
import {SHEET,openSheet,fmtDay,fmtWhen,row} from '../ui/sheets.js';
import {copyText} from '../console/rfb.js';

/* wall displays: a screen that cannot hold a passkey gets its own token, by a code the owner makes with display.pair (it asks for the passkey). It acts as a family member and never runs anything that needs a passkey. Revoking takes the token away at once */
const live=()=>DISPLAYS.filter(d=>!d.revoked_at);
function displaysHtml(){
  return `<h3 class="roomhead" style="font-size:17px">Wall displays</h3>
      <div class="rows" id="dp-rows">${live().map(d=>`<div class="rowi" data-dprow="${esc(d.id)}">${ICON('tablet')}<div class="t"><b>${esc(d.name)}</b><small>paired ${esc(fmtDay(d.created_at))} · last seen ${d.last_used_at?esc(fmtWhen(d.last_used_at)):'never'}</small></div><button class="pill" data-revdisp="${esc(d.id)}">Revoke</button></div>`).join('')||'<p class="quiet">No display is paired.</p>'}</div>
      <input class="field" id="dp-name" placeholder="A name for the display" aria-label="Display name" maxlength="64" autocomplete="off">
      <div class="acts" id="dp-acts"><button class="btn" id="dp-pair">${ICON('plus')}Pair a display</button></div><div id="dp-out"></div>
      <p class="p2">A display acts as a family member of its own: it shows and uses what you share with everyone, or what you give that display on the Sharing page, and never runs anything that needs a passkey. The code works once, for ten minutes.</p>
      <div class="rows">${row('wall','Sharing','Choose what displays and family can use',null,'data-open="sharing"')}</div>`}
function mountDisplays(root,again){
  loadDisplays().then(()=>{const ids=live().map(d=>d.id).join();if(ids!==$$('[data-dprow]',root).map(x=>x.dataset.dprow).join())again()}).catch(()=>{});
  $$('[data-revdisp]',root).forEach(b=>b.onclick=async()=>{if(!b.dataset.armed){b.dataset.armed='1';b.textContent='Tap again to revoke';setTimeout(()=>{if(b.isConnected){delete b.dataset.armed;b.textContent='Revoke'}},4000);return}
    b.disabled=true;try{await api('DELETE','/displays/'+enc(b.dataset.revdisp));await loadDisplays();toast('Display revoked.','ok');again()}catch(e){b.disabled=false;toast(e.message,'fail')}});
  $('#dp-pair',root).onclick=()=>{const name=$('#dp-name',root).value.trim();const what=name||'a display';
    const a=A({action:'display.pair',target:'new',params:name?{name}:{},cls:'key',owner:true,key:'display-new',label:'Pair '+what,holdLabel:'Hold to make a code',targetName:what,deviceName:'display list',doneText:'Code made'});
    a.onDone=(rt,v)=>{const out=$('#dp-out',root);const p=v&&v.display_pairing;if(!out||!p)return;out.innerHTML=`<p class="p2">Enter this on the display before ${esc(fmtWhen(p.expires_at))}. It is shown only now.</p><div class="copyrow"><code class="code" id="dp-code">${esc(p.code)}</code><button class="btn" id="dp-copy">Copy</button></div>`;$('#dp-copy',out).onclick=()=>copyText(p.code,$('#dp-copy',out),$('#dp-code',out));loadDisplays().catch(()=>{})};
    armGuard(a,$('#dp-acts',root),{channel:'touch'})}}

const passkeysSheets={
  passkeys(){
    const html=`<div class="rows" id="pk-rows">${PASSKEYS.map(k=>`<div class="rowi" data-pkrow="${esc(k.id)}">${ICON('key')}<div class="t"><b>${esc(k.name)}${k.in_use?'<span class="tag">this device</span>':''}${k.recovery?'<span class="tag">recovery</span>':''}</b><small>added ${esc(fmtDay(k.created_at))} · last used ${k.last_used_at?esc(fmtWhen(k.last_used_at)):'never'}</small></div><button class="pill" data-revoke="${esc(k.id)}">Remove</button></div>`).join('')}</div>
      <div id="pk-form" hidden style="display:flex;flex-direction:column;gap:12px"><input class="field" id="pk-name" placeholder="A name for the new passkey" aria-label="Passkey name" maxlength="64" autocomplete="off"><div class="rowi">${ICON('usb')}<div class="t"><b>Recovery key</b><small>Keep it offline for when everything else is lost</small></div><button class="toggle" role="switch" aria-checked="false" aria-label="Recovery key" id="pk-rec"></button></div></div>
      <div class="acts" id="pk-acts"><button class="btn" id="pk-add">${ICON('plus')}Add a passkey</button><button class="btn" data-act="signout">${ICON('out')}Sign out here</button></div>
      <div id="pk-out"></div>
      <p class="p2">Passkeys are the only way in. There is no password.</p>
      ${displaysHtml()}`;
    const again=()=>{if(SHEET.type==='passkeys')openSheet('passkeys',null,{replace:true,focus:'keep'})};
    return {title:'Passkeys',html,mount(root){
      loadPasskeys().then(()=>{const ids=PASSKEYS.map(k=>k.id).join();if(ids!==$$('[data-pkrow]',root).map(x=>x.dataset.pkrow).join())again()}).catch(()=>{});
      $$('[data-revoke]',root).forEach(b=>b.onclick=()=>{const rowEl=b.closest('.rowi');const a=ACT.revoke(b.dataset.revoke);a.onDone=()=>{loadPasskeys().catch(()=>{}).then(()=>setTimeout(again,2700))};armGuard(a,rowEl,{channel:'touch'})});
      const rec=$('#pk-rec',root);rec.onclick=()=>rec.setAttribute('aria-checked',String(rec.getAttribute('aria-checked')!=='true'));
      $('#pk-add',root).onclick=()=>{const form=$('#pk-form',root);if(form.hidden){form.hidden=false;$('#pk-name',root).focus();return}const name=$('#pk-name',root).value.trim();if(!name){toast('Give the new passkey a name first.','');return}
        const a=A({action:'passkey.register',target:'new',params:{name,recovery:rec.getAttribute('aria-checked')==='true'},cls:'key',owner:true,key:'key-new',label:'Add the '+name+' passkey',holdLabel:'Hold to open the window',pkLabel:'First, approve with a passkey you already have'+(PASSKEYS.length===1?' ('+PASSKEYS[0].name+')':'')+'. Your new key comes after this.',pkWait:'Use your existing passkey now, not the new one.',targetName:name,deviceName:'passkey store',doneText:'Ready'});
        a.onDone=(rt,v)=>{const out=$('#pk-out',root);if(!v.registration||!out)return;out.innerHTML=`<div class="acts"><button class="btn primary" id="pk-create">${ICON('key')}Use this device</button><button class="btn" id="pk-fido">${ICON('usb')}Use a security key</button></div><p class="p2">A security key needs a PIN set on it.</p>`;const create=prefer=>async()=>{const bs=$$('#pk-create,#pk-fido',out);bs.forEach(x=>x.disabled=true);try{const credential=await passkeyCreate(v.registration.options,prefer);await api('POST','/passkeys/register/finish',{ceremony_id:v.registration.ceremony_id,credential});await loadPasskeys();toast('Passkey added.','ok');again()}catch(e){bs.forEach(x=>x.disabled=false);toast(e instanceof ApiErr?e.message:passkeyWords(e,prefer==='security-key'),'fail')}};$('#pk-create',out).onclick=create();$('#pk-fido',out).onclick=create('security-key')};
        armGuard(a,$('#pk-acts',root),{channel:'touch'})};
      mountDisplays(root,again)}};
  },
};

export {passkeysSheets};
