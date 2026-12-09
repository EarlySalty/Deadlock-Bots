import {Client,uuid,duration,when,bytes,studioTabs} from './api.mjs';
import {mediaBusyGet} from './delta_web_media_retry.mjs';
import {mountVoteManagement} from './delta_web_vote_manage.mjs';
const $=id=>document.getElementById(id);
const node=(tag,t,attrs={})=>{const e=document.createElement(tag);if(t!=null)e.textContent=String(t);for(const [k,v] of Object.entries(attrs))e.setAttribute(k,v);return e;};
const button=(t,f,cls='b')=>{const b=node('button',t,{type:'button',class:cls});b.onclick=f;return b;};
const chip=(t,tone)=>node('span',t,tone?{class:'chip','data-tone':tone}:{class:'chip'});
const labelled=(label,control)=>{const l=node('label',label);l.append(control);return l;};
const check=(label)=>{const l=node('label',null,{class:'check'}),e=node('input',null,{type:'checkbox'});l.append(e,document.createTextNode(label));return [l,e];};
const card=(title,aside)=>{const c=node('section',null,{class:'card'}),h=node('header');h.append(node('h2',title));if(aside)h.append(aside);c.append(h);return c;};
const guild=location.pathname.match(/^\/community-clips\/([1-9][0-9]{0,19})\/ops\.html$/)?.[1];
const ownerMode=new URLSearchParams(location.search).has('owner');
const PANEL_NEED='Für Einreichungen fehlt ein passender Kanal: ein Textkanal, in dem @everyone nicht schreiben darf.';
const ACTIONS=[['read','Ansehen'],['edit','Bearbeiten'],['review','Einreichungen prüfen'],['approve','Freigeben'],['export','Exportieren'],['upload','Hochladen'],['schedule','Planen'],['publish','Veröffentlichen'],['vote.manage','Abstimmungen verwalten'],['incident','Rechte sperren'],['team.read','Team-Meldungen lesen'],['team.ack','Meldungen bestätigen'],['operator.inspect','Betrieb einsehen'],['operator.resolve','Probleme klären'],['operator.retry','Erneut ausführen']];
const EVENT={'team.alert':'Team-Meldung','discord.announce':'Discord-Ankündigung','creator.notify':'Nachricht an Einreicher','publication.public':'Veröffentlichungshinweis','retention.due':'Aufbewahrungsfrist'};
const EFFECT={team:'Team-Meldung',announce:'Ankündigung',poll:'Abstimmung',panel:'Einreichungs-Panel',dm:'Direktnachricht'};
let api,csrf,busy=false,epoch=0,timer,failed=false,loading=0,lost=false,dirCache=null,openSettings=false;
function status(t){$('status').textContent=t;}
function stopVideos(){for(const v of document.querySelectorAll('video')){v.removeAttribute('src');v.load();}}
function reset(){stopVideos();$('content').replaceChildren();}
function signedOut(){epoch++;reset();csrf=null;status('Sitzung abgelaufen. Seite neu laden.');}
class HttpError extends Error{constructor(status,code){super('HTTP '+status);this.status=status;this.code=code||'';}}
async function errorCode(r){try{const b=await r.json();for(const c of [b?.error,b?.code,b?.error?.code])if(typeof c==='string')return c;}catch{}return '';}
const unavailable=title=>{const c=card(title,chip('Nicht erreichbar','warn'));c.append(node('p','Dieser Bereich lässt sich gerade nicht laden. Beim nächsten Aktualisieren wird es erneut versucht.',{class:'hint'}));return c;};
const settle=p=>p.then(v=>({v}),e=>({e}));
function section(title,r,render){if(r.e)return unavailable(title);try{return render(r.v);}catch{return unavailable(title);}}
async function request(path,body){
 if(!path.startsWith('/community-clips/'))throw new Error('scope');
 const h={Accept:'application/json'};
 if(body!==undefined){if(!csrf)throw new Error('session');h['X-CSRF-Token']=csrf;h['Content-Type']='application/json';}
 const r=await mediaBusyGet(fetch,path,{method:body===undefined?'GET':'POST',headers:h,body:body===undefined?undefined:JSON.stringify(body),credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok){if(r.status===401)signedOut();throw new HttpError(r.status,await errorCode(r));}
 return r.status===204?null:(await r.json()).data;
}
const REASON={
 discord_unavailable:'Discord hat nicht rechtzeitig geantwortet.',
 retry_later:'Discord oder die Datenbank hat gerade nicht geantwortet. Bitte gleich erneut versuchen.',
 submission_not_ready:'Die Einreichung auf der Website ist noch nicht fertig eingerichtet. Bitte unter Einstellungen Einreichungskanal und Lizenzseite prüfen.',
 delivery_uncertain:'Unklar, ob Discord die Nachricht angenommen hat. Bitte unter Probleme nachsehen und dort bestätigen.',
 stale:'Der Stand hat sich inzwischen geändert. Bitte erneut versuchen.',
 submit_channel_writable:'Im Einreichungskanal dürfen Mitglieder noch schreiben oder Threads erstellen. Bitte das in Discord sperren oder einen anderen Kanal wählen.',
 submit_channel_missing:'Den Einreichungskanal gibt es nicht mehr oder der Bot sieht ihn nicht.',
 announce_channel_missing:'Den Ankündigungskanal gibt es nicht mehr oder der Bot sieht ihn nicht.',
 team_channel_missing:'Den Team-Kanal gibt es nicht mehr oder der Bot sieht ihn nicht.',
 team_channel_public:'Der Team-Kanal ist für alle sichtbar. Bitte einen privaten Kanal wählen.',
 same_channel:'Einreichungen, Ankündigungen und Team brauchen jeweils einen eigenen Kanal.',
 invalid:'Bitte die Eingaben prüfen: Lizenzseite mit https://, Umfragedauer 1 bis 768 Stunden.',
 invalid_request:'Eine Rolle gibt es nicht mehr. Bitte die Kanalliste neu laden und erneut speichern.',
 conflict:'Das wurde inzwischen an anderer Stelle geändert. Bitte die Seite neu laden.'
};
const KEPT=' Deine Änderungen sind noch da, bitte gleich erneut speichern.';
function reason(e){
 if(e?.code&&Object.prototype.hasOwnProperty.call(REASON,e.code))return {text:REASON[e.code],retry:e.code==='discord_unavailable'||e.code==='retry_later'};
 if(e?.status===409)return {text:REASON.conflict,retry:false};
 if(e?.status===401)return {text:'Sitzung abgelaufen. Seite neu laden.',retry:false};
 if(e?.status===403)return {text:'Dafür fehlt dir gerade die Berechtigung.',retry:false};
 if(e?.status>=500)return {text:'Der Server antwortet gerade nicht.',retry:true};
 return {text:'Hat nicht geklappt.',retry:true};
}
function failure(e,edits){
 const r=reason(e);
 if(edits)return r.text+(r.retry?KEPT:' Deine Änderungen sind noch da.');
 return r.text;
}
function say(key,t){const el=key?document.querySelector('[data-say="'+key+'"]'):null;if(el)el.textContent=t;else status(t);}
const sayEl=key=>node('p','',{class:'say','data-say':key,role:'status','aria-live':'polite'});
async function mutate(path,body,opt={}){
 const key=opt.key||'';
 if(busy)return false;
 if(!csrf){say(key,'Einen Moment, die Seite lädt noch. Bitte gleich erneut versuchen.');return false;}
 busy=true;
 const locked=[...document.querySelectorAll('#content button')].filter(b=>!b.disabled);
 for(const b of locked)b.disabled=true;
 if(key)say(key,'Wird gespeichert …');
 let ok=false,error=null;
 try{await request(path,body);ok=true;}catch(e){error=e;}
 busy=false;
 if(!ok&&opt.edits){for(const b of locked)b.disabled=false;say(key,failure(error,true));return false;}
 if(opt.directory)dirCache=null;
 await refresh();
 say(key,ok?(opt.done||'Gespeichert.'):failure(error,false)+' Der Stand wurde neu geladen.');
 return ok;
}
function preview(row,path){
 const holder=node('div',null,{class:'clip-media'});
 const b=button('Vorschau',()=>{const v=node('video',null,{controls:'',preload:'none',autoplay:''});v.src=path+'/preview';v.onerror=()=>status('Vorschau gerade nicht verfügbar.');holder.replaceChildren(v);b.remove();});
 return [b,holder];
}
function reviewRow(r,canApprove,web){
 const path=(web?'/community-clips/review/web/':'/community-clips/review/')+r.operation_id;
 const li=node('li'),meta=node('div',null,{class:'line'}),facts=[when(r.created_at),duration(r.duration_ms),bytes(r.size_bytes)].filter(Boolean).join(' · ');
 meta.append(node('span',facts));
 const chips=node('div',null,{class:'chips'});
 chips.append(r.reviewed?chip('Geprüft','ok'):chip('Offen','warn'));
 if(web&&r.reviewed)chips.append(r.stalled===true?chip('Übernahme stockt','warn'):chip('Wird übernommen'));
 meta.append(chips);li.append(meta);
 const actions=node('div',null,{class:'row-actions'});
 let media=null;
 if(!r.committed&&!(web&&r.reviewed)){const [b,m]=preview(r,path);actions.append(b);media=m;}
 if(canApprove&&!(web&&r.reviewed)){
  if(r.reviewed||r.committed)actions.append(button('Fortsetzen',()=>mutate(path+'/approve',{confirmed_deadlock:false}),'b b-go'));
  else{const [l,e]=check('Ist Deadlock');const go=button('Freigeben',()=>{if(e.checked)mutate(path+'/approve',{confirmed_deadlock:true});else status('Erst bestätigen, dass der Clip Deadlock zeigt.');},'b b-go');actions.append(l,go);}
 }
 if(actions.children.length)li.append(actions);
 if(media)li.append(media);
 return li;
}
const counted=(n,more)=>String(n)+(more?'+':'');
function reviewCard(title,items,canApprove,web,more){
 const valid=items.filter(r=>uuid(r.operation_id));
 const c=card(title,chip(counted(valid.length,more)));
 if(!valid.length){c.append(node('p','Nichts offen. Neue Einreichungen erscheinen hier automatisch.',{class:'hint'}));return c;}
 const list=node('ul',null,{class:'list'});for(const r of valid)list.append(reviewRow(r,canApprove,web));c.append(list);return c;
}
const channelOf=(dir,id)=>(dir?.channels||[]).find(c=>c.id===id)||null;
const channelLabel=(dir,id)=>{if(!id)return 'Keiner';const c=channelOf(dir,id);return c?'#'+c.name:dir?'Kanal fehlt oder ist für den Bot unsichtbar':'Kanalliste lädt nicht';};
function channelSelect(name,all,current,{optional=false,eligible=()=>true,why=''}={}){
 const s=node('select',null,{name});
 if(optional)s.append(node('option','Keiner',{value:''}));
 if(current&&!all.some(c=>c.id===current))s.append(node('option',all.length?'Kanal fehlt oder ist unsichtbar':'Gespeicherter Kanal',{value:current}));
 for(const c of all){const ok=eligible(c),o=node('option','#'+c.name+(ok?'':' · '+why),{value:c.id});if(!ok&&c.id!==current)o.disabled=true;s.append(o);}
 s.value=current||(optional?'':all.find(eligible)?.id||'');
 return s;
}
function factRow(label,value,...extra){
 const row=node('div',null,{class:'fact'}),l=node('span',label,{class:'fact-label'}),v=node('span',null,{class:'fact-value'});
 v.append(value instanceof Node?value:document.createTextNode(value),...extra);row.append(l,v);return row;
}
function panelState(v){
 const panel=v.panel,cfg=v.config||{},moved=!!panel&&!!cfg.submit_channel_id&&panel.channel_id!==cfg.submit_channel_id;
 if(!panel)return {chip:chip('Noch nicht veröffentlicht','warn'),current:false,moved};
 if(moved)return {chip:chip('Liegt im alten Kanal','warn'),current:false,moved};
 if(v.panel_current===false)return {chip:chip('Veraltet','warn'),current:false,moved};
 if(v.panel_current===true)return {chip:chip('Veröffentlicht','ok'),current:true,moved};
 return {chip:chip('Unklar'),current:false,moved};
}
function overviewCard(v,dir,problems){
 const c=card('Überblick'),cfg=v.config||{},facts=node('div',null,{class:'facts-list'});
 const sub=channelOf(dir,cfg.submit_channel_id),ready=!!sub&&sub.panel===true;
 const subNote=!cfg.submit_channel_id?chip('Fehlt','bad'):dir&&!sub?chip('Nicht gefunden','bad'):sub&&!sub.panel?chip('Mitglieder können schreiben','bad'):null;
 facts.append(factRow('Einreichungskanal',channelLabel(dir,cfg.submit_channel_id),...(subNote?[subNote]:[])));
 const p=panelState(v);
 const publish=button(v.panel?'Panel aktualisieren':'Panel veröffentlichen',()=>{if(confirm(v.panel?'Panel in Discord aktualisieren?':'Panel jetzt im Einreichungskanal veröffentlichen?'))mutate('/community-clips/owner/panel',{revision:v.revision},{key:'overview',done:'Panel ist in Discord.'});},p.current?'b':'b b-go');
 if(dir&&!ready)publish.disabled=true;
 facts.append(factRow('Einreichungs-Panel',p.chip,publish));
 facts.append(factRow('Ankündigungen',channelLabel(dir,cfg.announce_channel_id)));
 facts.append(factRow('Team-Meldungen',channelLabel(dir,cfg.team_channel_id)));
 if(problems)facts.append(factRow('Probleme',problems));
 c.append(facts);
 if(dir&&sub&&!sub.panel)c.append(node('p','Im Einreichungskanal dürfen Mitglieder noch schreiben oder Threads erstellen. Sperre in Discord für @everyone „Nachrichten senden“, „Nachrichten in Threads senden“ und beide „Threads erstellen“, dann unter Einstellungen „Kanalliste neu laden“.',{class:'warn'}));
 if(p.moved){const more=node('details'),s=node('summary','Altes Panel');more.append(s,button('Altes Panel ist entfernt',()=>{if(confirm('Wurde das alte Panel in Discord wirklich gelöscht?'))mutate('/community-clips/owner/retire-panel',{},{key:'overview'});}));c.append(more);}
 c.append(sayEl('overview'));
 c.classList.add('wide');
 return c;
}
function settingsCard(v,dir){
 const cfg=v.config||{},all=dir?.channels||[],f=node('form',null,{class:'form'});
 const wrap=node('details',null,{class:'card fold wide'}),sum=node('summary');sum.append(node('h2','Einstellungen'),node('span','Kanäle, Umfragedauer, Uploadgröße',{class:'hint'}));wrap.append(sum);
 if(!cfg.submit_channel_id||!cfg.announce_channel_id||openSettings)wrap.open=true;
 wrap.ontoggle=()=>{openSettings=wrap.open;};
 const submit=channelSelect('submit',all,cfg.submit_channel_id,{eligible:c=>c.panel===true,why:'Mitglieder können schreiben'});
 const announce=channelSelect('announce',all,cfg.announce_channel_id);
 const team=channelSelect('team',all,cfg.team_channel_id,{optional:true,eligible:c=>c.team===true,why:'öffentlich sichtbar'});
 const license=node('input',null,{type:'url',required:'',maxlength:'500'});license.value=cfg.license_url||'';
 const hours=node('input',null,{type:'number',min:'1',max:'768',step:'1',required:''});hours.value=cfg.poll_hours??'';
 const originalBytes=Number(cfg.max_upload_bytes);
 const mb=node('input',null,{type:'number',min:'1',step:'1',required:''});mb.value=Number.isFinite(originalBytes)&&originalBytes>0?String(Math.max(1,Math.round(originalBytes/1048576))):'';
 const initialMb=mb.value;
 const row1=node('div',null,{class:'form-row'});row1.append(labelled('Einreichungen',submit),labelled('Ankündigungen',announce),labelled('Team-Meldungen',team));
 const row2=node('div',null,{class:'form-row'});row2.append(labelled('Umfragedauer in Stunden',hours),labelled('Max. Uploadgröße in MB',mb));
 f.append(row1,node('p','Für Einreichungen passen nur Textkanäle, in denen Mitglieder nicht schreiben dürfen. Dort steht das Panel mit dem Button.',{class:'hint'}),row2,labelled('Lizenzseite',license));
 if(!dir)f.append(node('p','Kanalliste gerade nicht verfügbar.',{class:'warn'}));
 else if(!all.length)f.append(node('p','Der Bot sieht keinen Textkanal. Bitte seine Kanalrechte prüfen.',{class:'warn'}));
 else if(!all.some(x=>x.panel))f.append(node('p',PANEL_NEED,{class:'warn'}));
 const bar=node('div',null,{class:'save-bar'});
 bar.append(node('button','Speichern',{type:'submit',class:'b b-go'}),button('Kanalliste neu laden',()=>{dirCache=null;refresh().then(()=>say('settings','Kanalliste neu geladen.'));},'b b-ghost'),sayEl('settings'));
 f.append(bar);
 f.onsubmit=e=>{
  e.preventDefault();
  const maxBytes=mb.value===initialMb&&Number.isSafeInteger(originalBytes)?originalBytes:Number(mb.value)*1048576;
  const body={revision:v.revision,submit_channel_id:submit.value,announce_channel_id:announce.value,team_channel_id:team.value,license_url:license.value.trim(),poll_hours:Number(hours.value),max_upload_bytes:maxBytes};
  if(!body.license_url.startsWith('https://'))return say('settings','Die Lizenzseite muss mit https:// beginnen.');
  if(!Number.isSafeInteger(body.poll_hours)||!Number.isSafeInteger(body.max_upload_bytes)||body.max_upload_bytes<=0)return say('settings','Zahlen prüfen.');
  if(!body.submit_channel_id||!body.announce_channel_id){
   if(!dir)return say('settings','Bitte Kanäle wählen. Die Kanalliste lädt gerade nicht, bitte später neu laden.');
   return say('settings',body.submit_channel_id?'Bitte einen Kanal für Ankündigungen wählen.':PANEL_NEED);
  }
  const picked=[body.submit_channel_id,body.announce_channel_id,body.team_channel_id].filter(Boolean);
  if(new Set(picked).size!==picked.length)return say('settings',REASON.same_channel);
  mutate('/community-clips/owner/config',body,{key:'settings',directory:true,edits:true});
 };
 wrap.append(f);
 return wrap;
}
const PRESETS=[['all','Alles',ACTIONS.map(a=>a[0])],['review','Prüfen',['read','review','approve','vote.manage','team.read','team.ack']],['cut','Schnitt',['read','edit','review','export','upload','team.read','team.ack']]];
const presetOf=set=>PRESETS.find(([,,list])=>list.length===set.size&&list.every(a=>set.has(a)))?.[0]||'custom';
const grantKey=grants=>JSON.stringify([...grants].map(([id,set])=>[id,[...set].sort()]).sort((a,b)=>a[0]<b[0]?-1:a[0]>b[0]?1:0));
function permissionCard(v,dir){
 if(!Number.isSafeInteger(v.revision)||!Array.isArray(v.permissions))throw new Error('Berechtigungsstand ungültig');
 const known=new Map((dir?.roles||[]).map(r=>[r.id,r.name]));
 let actions=[...ACTIONS];
 const grants=new Map();
 for(const p of v.permissions){if(!/^[1-9][0-9]{0,19}$/.test(p.role_id)||typeof p.action!=='string'||!p.action)throw new Error('Berechtigungsstand ungültig');if(!actions.some(a=>a[0]===p.action))actions=actions.concat([[p.action,p.action]]);if(!grants.has(p.role_id))grants.set(p.role_id,new Set());grants.get(p.role_id).add(p.action);}
 const initial=grantKey(grants);
 const c=card('Rechte'),f=node('form',null,{class:'form'}),rows=node('div',null,{class:'perm-list'});
 const gone=id=>dir&&!known.has(id);
 const touched=()=>say('rights',grantKey(grants)===initial?'':'Noch nicht gespeichert.');
 function roleRow(id,set){
  const box=node('div',null,{class:'perm'}),head=node('div',null,{class:'perm-head'}),label=known.get(id)||'Unbekannte Rolle';
  const left=node('span',null,{class:'perm-name'});left.append(node('strong',label));if(gone(id))left.append(chip('Rolle gelöscht','bad'));
  const preset=node('select',null,{'aria-label':'Rechte für '+label});
  for(const [k,text] of PRESETS)preset.append(node('option',text,{value:k}));
  preset.append(node('option','Eigene',{value:'custom'}));
  const more=node('details',null,{class:'perm-more'}),sum=node('summary'),grid=node('div',null,{class:'perm-grid'});
  let boxes=[];
  const count=()=>{sum.textContent='Anpassen · '+set.size+' von '+actions.length;preset.value=presetOf(set);};
  for(const [a,text] of actions){const [l,e]=check(text);e.checked=set.has(a);e.dataset.action=a;e.onchange=()=>{if(e.checked)set.add(a);else set.delete(a);count();touched();};boxes=boxes.concat(e);grid.append(l);}
  preset.onchange=()=>{const p=PRESETS.find(x=>x[0]===preset.value);if(!p){more.open=true;return;}set.clear();for(const a of p[2])set.add(a);for(const e of boxes)e.checked=set.has(e.dataset.action);count();touched();};
  more.append(sum,grid);count();
  head.append(left,preset,button('Entfernen',()=>{box.remove();grants.delete(id);fillAdd();touched();},'b b-ghost'));
  box.append(head,more);box.dataset.role=id;return box;
 }
 for(const [id,set] of grants)rows.append(roleRow(id,set));
 const add=node('select',null,{'aria-label':'Rolle hinzufügen'}),addRow=node('div',null,{class:'row-actions'});
 function fillAdd(){add.replaceChildren(node('option','Rolle hinzufügen …',{value:''}));for(const [id,name] of known)if(!grants.has(id))add.append(node('option',name,{value:id}));addRow.hidden=add.options.length<2;}
 add.onchange=()=>{const id=add.value;if(!id)return;const set=new Set(PRESETS[1][2]);grants.set(id,set);rows.querySelector(':scope > .hint')?.remove();rows.append(roleRow(id,set));fillAdd();touched();};
 fillAdd();addRow.append(add);
 if(!grants.size)rows.append(node('p','Noch keine Rolle freigeschaltet.',{class:'hint'}));
 if(!dir)f.append(node('p','Rollenliste gerade nicht verfügbar. Bitte später neu laden.',{class:'warn'}));
 const bar=node('div',null,{class:'save-bar'});bar.append(node('button','Rechte speichern',{type:'submit',class:'b b-go'}),sayEl('rights'));
 f.append(node('p','Alles: volle Redaktion. Prüfen: Einreichungen sichten, freigeben, Abstimmungen. Schnitt: bearbeiten, hochladen, exportieren.',{class:'hint'}),rows,addRow,bar);
 f.onsubmit=e=>{
  e.preventDefault();
  let permissions=[];for(const [id,set] of grants){if(gone(id))continue;for(const a of set)permissions=permissions.concat({role_id:id,action:a});}
  if(permissions.length>256)return say('rights','Zu viele Einträge.');
  mutate('/community-clips/owner/permissions',{revision:v.revision,permissions},{key:'rights',done:'Rechte gespeichert.',edits:true});
 };
 c.append(f);c.classList.add('wide');return c;
}
function messageLink(value,dm){const m=/^https:\/\/(?:ptb\.|canary\.)?discord(?:app)?\.com\/channels\/(@me|\d{1,20})\/(\d{1,20})\/(\d{1,20})\/?$/.exec(String(value??'').trim());return m&&m[1]===(dm?'@me':guild)?{channel_id:m[2],message_id:m[3]}:null;}
function problemsCard(uncertain,dlq){
 if(!uncertain&&!dlq)return unavailable('Probleme');
 const partial=!uncertain||!dlq,more=!!uncertain?.more||!!dlq?.more;
 const items=(uncertain?.items||[]).filter(r=>typeof r.operation==='string'&&Number.isSafeInteger(r.generation)),jobs=(dlq?.items||[]).filter(r=>uuid(r.event_id));
 const total=items.length+jobs.length;
 const c=card('Probleme',total?chip(counted(total,more),'bad'):partial?chip('Unvollständig','warn'):chip('Keine','ok'));
 if(partial)c.append(node('p','Ein Teil der Problemliste lässt sich gerade nicht laden.',{class:'warn'}));
 if(!total){if(!partial)c.append(node('p','Alles läuft.',{class:'hint'}));return c;}
 const list=node('ul',null,{class:'list'});
 for(const r of items){
  const li=node('li'),prefix=r.operation.split(':')[0],dm=prefix==='dm',kind=EFFECT[prefix]||'Discord-Nachricht';
  const line=node('div',null,{class:'line'});line.append(node('span',kind+' · '+when(r.updated_at)),chip('Unklar, ob gesendet','warn'));
  const link=node('input',null,{type:'url',placeholder:'Link zur Nachricht in Discord','aria-label':'Link zur Nachricht'});
  const act=node('div',null,{class:'row-actions'});act.append(link,button('Nachricht ist da',()=>{const ids=messageLink(link.value,dm);if(!ids)return status(dm?'Bitte den Link zur Direktnachricht einfügen.':'Bitte einen Nachrichtenlink aus diesem Server einfügen.');mutate('/community-clips/owner/reconcile',{operation:r.operation,generation:r.generation,...ids});}));
  li.append(line,act);list.append(li);
 }
 for(const r of jobs){
  const li=node('li'),line=node('div',null,{class:'line'});
  line.append(node('span',(EVENT[r.event_type]||'Auftrag')+' · '+when(r.occurred_at)),chip(r.attempts===1?'1 Versuch fehlgeschlagen':r.attempts+' Versuche fehlgeschlagen','bad'));
  line.append(button('Erneut versuchen',()=>{if(confirm('Diesen Auftrag erneut versuchen?'))mutate('/community-clips/owner/dlq/'+r.event_id+'/retry',{generation:r.generation});}));
  li.append(line);list.append(li);
 }
 c.append(list);return c;
}
async function optional(path){try{return await request(path);}catch{return null;}}
async function loadReview(cap,n){
 const out=[];
 const native=cap.review?settle(request('/community-clips/review')):null;
 const web=cap.review?optional('/community-clips/review/web'):null;
 const votes=cap.vote===true?settle(request('/community-clips/studio/vote/api/contests')):null;
 if(native){
  const r=await native;if(n!==epoch)return null;
  out.push(section('Discord',r,v=>reviewCard('Discord',v.items||[],cap.approve===true,false,v.more===true)));
  const w=await web;if(n!==epoch)return null;
  out.push(w?section('Website',{v:w},v=>reviewCard('Website',v.items||[],cap.approve===true,true,v.more===true)):unavailable('Website'));
 }
 if(votes){const r=await votes;if(n!==epoch)return null;out.push(section('Abstimmungen',r,v=>{const holder=node('div');mountVoteManagement(holder,v,{mutate});return [...holder.children];}));}
 return out.flat();
}
const part=x=>x&&typeof x==='object'&&typeof x.state==='string'?x:{state:'error'};
const listOf=x=>x.state==='ok'||x.state==='empty'?{items:Array.isArray(x.data?.items)?x.data.items:[],more:x.data?.more===true}:null;
function overviewSection(title,x,render){
 if(x.state==='forbidden')return null;
 if(x.state==='ok'||x.state==='empty')return section(title,{v:x.data},render);
 return unavailable(title);
}
async function loadOwner(cap,n){
 const dir=dirCache?Promise.resolve(dirCache):optional('/community-clips/owner/directory').then(d=>{if(d)dirCache=d;return d;});
 const ov=await request('/community-clips/owner/overview');
 const d=await dir;if(n!==epoch)return null;
 const config=part(ov?.config),uncertain=part(ov?.uncertain),dlq=part(ov?.dlq),permissions=part(ov?.permissions);
 let problems=null,problemCard=null;
 if(uncertain.state!=='forbidden'||dlq.state!=='forbidden'){
  problemCard=problemsCard(listOf(uncertain),listOf(dlq));
  const tone=problemCard.querySelector(':scope > header .chip');
  problems=tone?tone.cloneNode(true):null;
  if(tone?.dataset.tone==='ok')problemCard=null;
 }
 return [overviewSection('Überblick',config,x=>overviewCard(x,d,problems)),problemCard,overviewSection('Rechte',permissions,x=>permissionCard(x,d)),overviewSection('Einstellungen',config,x=>settingsCard(x,d))].filter(Boolean);
}
async function refresh(){
 if(busy)return;
 try{await load();}finally{if(ownerMode)document.dispatchEvent(new Event('ccs-ops-refreshed'));}
}
async function load(){
 const n=++epoch;loading=n;
 try{
  const boot=await api.request('/dashboard');
  if(n!==epoch)return;
  if(boot.guild_id!==guild||!boot.capabilities||!boot.csrf_token)throw new Error('denied');
  csrf=boot.csrf_token;const cap=boot.capabilities;
  $('operations').replaceChildren(...studioTabs(cap,guild,ownerMode?'owner':'review',boot.enabled));
  $('title').textContent=ownerMode?'Owner':'Prüfen';
  const allowed=ownerMode?(cap.configure||cap.roles_manage):(boot.enabled&&(cap.review||cap.vote===true));
  if(!allowed){reset();status(ownerMode?'Dieser Bereich ist nur für den Owner.':boot.enabled?'Für das Prüfen fehlt dir die Berechtigung.':'Das Clip-Studio ist gerade ausgeschaltet.');return;}
  const cards=ownerMode?await loadOwner(cap,n):await loadReview(cap,n);
  if(!cards||n!==epoch)return;
  const y=scrollY;stopVideos();$('content').classList.toggle('owner',ownerMode);$('ops').classList.toggle('owner-page',ownerMode);$('content').replaceChildren(...cards);if(ownerMode)scrollTo(0,y);
  if(failed){failed=false;status('');}
 }catch(e){
  if(n!==epoch)return;
  if(e?.status===401){signedOut();return;}
  if(ownerMode&&e?.status===403){reset();status('Dieser Bereich ist nur für den Owner.');return;}
  failed=true;status(ownerMode?'Aktualisierung fehlgeschlagen. Bitte Seite neu laden.':$('content').children.length?'Aktualisierung fehlgeschlagen. Angezeigt wird der letzte Stand.':'Laden fehlgeschlagen. Seite neu laden.');
 }finally{if(loading===n){loading=0;lost=false;}}
}
const engaged=()=>$('content').contains(document.activeElement)||!!document.querySelector('#content video,#content input:checked');
const idle=()=>!ownerMode&&!busy&&!document.hidden&&!engaged();
let loop=0;
const poll=async t=>{if(t!==loop)return;if(idle())await refresh();if(t===loop)timer=setTimeout(()=>poll(t),25000);};
const recover=()=>{if(busy||document.hidden)return;if(lost){lost=false;refresh();}else if(failed&&!engaged())refresh();else if(idle())refresh();};
const restart=()=>{clearTimeout(timer);const t=++loop;timer=setTimeout(()=>poll(t),25000);};
if(guild){api=new Client(guild);if(ownerMode)import('/community-clips/owner/youtube/connect.mjs').catch(()=>status('YouTube-Bereich konnte nicht geladen werden.'));document.addEventListener('visibilitychange',()=>{if(document.hidden){if(loading){lost=true;loading=0;}epoch++;stopVideos();}else recover();});addEventListener('pagehide',()=>{if(loading){lost=true;loading=0;}epoch++;loop++;clearTimeout(timer);});addEventListener('pageshow',e=>{if(!e.persisted)return;restart();recover();});await refresh();restart();}
else status('Ungültiger Community-Pfad');
