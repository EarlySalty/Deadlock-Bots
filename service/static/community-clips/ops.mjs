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
let api,csrf,busy=false,epoch=0,timer,failed=false,loading=0,lost=false;
function status(t){$('status').textContent=t;}
function stopVideos(){for(const v of document.querySelectorAll('video')){v.removeAttribute('src');v.load();}}
function reset(){stopVideos();$('content').replaceChildren();}
function signedOut(){epoch++;reset();csrf=null;status('Sitzung abgelaufen. Seite neu laden.');}
class HttpError extends Error{constructor(status){super('HTTP '+status);this.status=status;}}
const unavailable=title=>{const c=card(title,chip('Nicht erreichbar','warn'));c.append(node('p','Dieser Bereich lässt sich gerade nicht laden. Beim nächsten Aktualisieren wird es erneut versucht.',{class:'hint'}));return c;};
const settle=p=>p.then(v=>({v}),e=>({e}));
function section(title,r,render){if(r.e)return unavailable(title);try{return render(r.v);}catch{return unavailable(title);}}
async function request(path,body){
 if(!path.startsWith('/community-clips/'))throw new Error('scope');
 const h={Accept:'application/json'};
 if(body!==undefined){if(!csrf)throw new Error('session');h['X-CSRF-Token']=csrf;h['Content-Type']='application/json';}
 const r=await mediaBusyGet(fetch,path,{method:body===undefined?'GET':'POST',headers:h,body:body===undefined?undefined:JSON.stringify(body),credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok){if(r.status===401)signedOut();throw new HttpError(r.status);}
 return r.status===204?null:(await r.json()).data;
}
async function mutate(path,body){
 if(busy)return;
 if(!csrf)return status('Einen Moment, die Seite lädt noch. Bitte gleich erneut versuchen.');
 busy=true;for(const b of document.querySelectorAll('#content button'))b.disabled=true;
 try{await request(path,body);status('Gespeichert.');}
 catch{status('Hat nicht geklappt. Der Stand wird neu geladen, bitte danach prüfen.');}
 finally{busy=false;await refresh();}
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
 if(web&&r.reviewed)chips.append(chip('Wartet auf Einreicher'));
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
function channelSelect(name,channels,current,optional,known){
 const s=node('select',null,{name});
 if(optional)s.append(node('option','Keiner',{value:''}));
 const ids=new Set(channels.map(c=>c.id));
 if(current&&!ids.has(current))s.append(node('option',known?'Kanal nicht mehr verfügbar':'Gespeicherter Kanal',{value:current}));
 for(const c of channels)s.append(node('option','#'+c.name,{value:c.id}));
 s.value=current||(optional?'':channels[0]?.id||'');
 return s;
}
function settingsCard(v,dir){
 const c=card('Einstellungen'),cfg=v.config||{},f=node('form',null,{class:'form'});
 const all=dir?.channels||[];
 const submit=channelSelect('submit',all.filter(x=>x.panel),cfg.submit_channel_id,false,!!dir);
 const announce=channelSelect('announce',all,cfg.announce_channel_id,false,!!dir);
 const team=channelSelect('team',all.filter(x=>x.team),cfg.team_channel_id,true,!!dir);
 const license=node('input',null,{type:'url',required:'',maxlength:'500'});license.value=cfg.license_url||'';
 const hours=node('input',null,{type:'number',min:'1',max:'768',step:'1',required:''});hours.value=cfg.poll_hours??'';
 const originalBytes=Number(cfg.max_upload_bytes);
 const mb=node('input',null,{type:'number',min:'1',step:'1',required:''});mb.value=Number.isFinite(originalBytes)&&originalBytes>0?String(Math.max(1,Math.round(originalBytes/1048576))):'';
 const initialMb=mb.value;
 const row1=node('div',null,{class:'form-row'});row1.append(labelled('Einreichungen',submit),labelled('Ankündigungen',announce),labelled('Team-Kanal',team));
 const row2=node('div',null,{class:'form-row'});row2.append(labelled('Umfragedauer in Stunden',hours),labelled('Max. Uploadgröße in MB',mb));
 f.append(row1,row2,labelled('Lizenzseite',license));
 if(!dir)f.append(node('p','Kanalliste gerade nicht verfügbar.',{class:'warn'}));
 else if(!all.length)f.append(node('p','Der Bot sieht keinen Textkanal. Bitte seine Kanalrechte prüfen.',{class:'warn'}));
 else if(!all.some(x=>x.panel))f.append(node('p',PANEL_NEED,{class:'warn'}));
 const save=node('button','Speichern',{type:'submit',class:'b b-go'});f.append(save);
 f.onsubmit=e=>{
  e.preventDefault();
  const maxBytes=mb.value===initialMb&&Number.isSafeInteger(originalBytes)?originalBytes:Number(mb.value)*1048576;
  const body={revision:v.revision,submit_channel_id:submit.value,announce_channel_id:announce.value,team_channel_id:team.value,license_url:license.value.trim(),poll_hours:Number(hours.value),max_upload_bytes:maxBytes};
  if(!body.license_url.startsWith('https://'))return status('Die Lizenzseite muss mit https:// beginnen.');
  if(!Number.isSafeInteger(body.poll_hours)||!Number.isSafeInteger(body.max_upload_bytes)||body.max_upload_bytes<=0)return status('Zahlen prüfen.');
  if(!body.submit_channel_id||!body.announce_channel_id){
   if(!dir)return status('Bitte Kanäle wählen. Die Kanalliste lädt gerade nicht, bitte später neu laden.');
   return status(body.submit_channel_id?'Bitte einen Kanal für Ankündigungen wählen.':PANEL_NEED);
  }
  if(body.submit_channel_id===body.announce_channel_id)return status('Einreichungen und Ankündigungen brauchen getrennte Kanäle.');
  mutate('/community-clips/owner/config',body);
 };
 c.append(f);
 const panel=v.panel,moved=!!panel&&!!cfg.submit_channel_id&&panel.channel_id!==cfg.submit_channel_id,stale=!!panel&&!moved&&v.panel_current===false,current=!!panel&&!moved&&v.panel_current===true;
 const line=node('div',null,{class:'line'}),left=node('span');left.append(document.createTextNode('Einreichungs-Panel '),!panel?chip('Fehlt','warn'):moved?chip('In altem Kanal','warn'):stale?chip('Veraltet','warn'):current?chip('Veröffentlicht','ok'):chip('Unklar'));line.append(left);
 line.append(button(panel?'Panel aktualisieren':'Panel veröffentlichen',()=>{if(confirm('Panel in Discord aktualisieren?'))mutate('/community-clips/owner/panel',{revision:v.revision});},current?'b':'b b-go'));
 c.append(line);
 if(moved){const more=node('details'),s=node('summary','Altes Panel');more.append(s,button('Altes Panel ist entfernt',()=>{if(confirm('Wurde das alte Panel in Discord wirklich gelöscht?'))mutate('/community-clips/owner/retire-panel',{});}));c.append(more);}
 return c;
}
function permissionCard(v,dir){
 if(!Number.isSafeInteger(v.revision)||!Array.isArray(v.permissions))throw new Error('Berechtigungsstand ungültig');
 const known=new Map((dir?.roles||[]).map(r=>[r.id,r.name])),actions=[...ACTIONS];
 const grants=new Map();
 for(const p of v.permissions){if(!/^[1-9][0-9]{0,19}$/.test(p.role_id)||typeof p.action!=='string'||!p.action)throw new Error('Berechtigungsstand ungültig');if(!actions.some(a=>a[0]===p.action))actions.push([p.action,p.action]);if(!grants.has(p.role_id))grants.set(p.role_id,new Set());grants.get(p.role_id).add(p.action);}
 const c=card('Rechte'),f=node('form',null,{class:'form'}),rows=node('div');
 const gone=id=>dir&&!known.has(id);
 function roleBlock(id,set){
  const box=node('div',null,{class:'perm'}),head=node('div',null,{class:'perm-head'}),name=node('strong',known.get(id)||'Unbekannte Rolle');
  const left=node('span');left.append(name);if(gone(id))left.append(document.createTextNode(' '),chip('Rolle gelöscht','bad'));
  head.append(left,button('Entfernen',()=>{box.remove();grants.delete(id);fillAdd();},'b b-ghost'));
  const grid=node('div',null,{class:'perm-grid'});
  for(const [a,label] of actions){const [l,e]=check(label);e.checked=set.has(a);e.onchange=()=>{e.checked?set.add(a):set.delete(a);};grid.append(l);}
  box.append(head,grid);box.dataset.role=id;return box;
 }
 for(const [id,set] of grants)rows.append(roleBlock(id,set));
 const add=node('select',null,{'aria-label':'Rolle hinzufügen'}),addRow=node('div',null,{class:'row-actions'});
 function fillAdd(){add.replaceChildren(node('option','Rolle hinzufügen',{value:''}));for(const [id,name] of known)if(!grants.has(id))add.append(node('option',name,{value:id}));addRow.hidden=add.options.length<2;}
 add.onchange=()=>{const id=add.value;if(!id)return;const set=new Set(['read']);grants.set(id,set);rows.append(roleBlock(id,set));fillAdd();};
 fillAdd();addRow.append(add);
 if(!grants.size)rows.append(node('p','Noch keine Rolle freigeschaltet.',{class:'hint'}));
 if(!dir)f.append(node('p','Rollenliste gerade nicht verfügbar. Bitte später neu laden.',{class:'warn'}));
 f.append(rows,addRow,node('button','Rechte speichern',{type:'submit',class:'b b-go'}));
 f.onsubmit=e=>{
  e.preventDefault();
  const permissions=[];for(const [id,set] of grants){if(gone(id))continue;for(const a of set)permissions.push({role_id:id,action:a});}
  if(permissions.length>256)return status('Zu viele Einträge.');
  mutate('/community-clips/owner/permissions',{revision:v.revision,permissions});
 };
 c.append(f);return c;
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
 const dir=optional('/community-clips/owner/directory');
 const ov=await request('/community-clips/owner/overview');
 const d=await dir;if(n!==epoch)return null;
 const config=part(ov?.config),uncertain=part(ov?.uncertain),dlq=part(ov?.dlq),permissions=part(ov?.permissions);
 const out=[];
 if(uncertain.state!=='forbidden'||dlq.state!=='forbidden')out.push(problemsCard(listOf(uncertain),listOf(dlq)));
 out.push(overviewSection('Einstellungen',config,x=>settingsCard(x,d)),overviewSection('Rechte',permissions,x=>permissionCard(x,d)));
 return out.filter(Boolean);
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
  stopVideos();$('content').replaceChildren(...cards);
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
