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
const ACTIONS=[['read','Ansehen'],['edit','Bearbeiten'],['review','Einreichungen prüfen'],['approve','Freigeben'],['export','Exportieren'],['upload','Hochladen'],['schedule','Planen'],['publish','Veröffentlichen'],['vote.manage','Abstimmungen verwalten'],['incident','Rechte sperren'],['team.read','Team-Meldungen lesen'],['team.ack','Meldungen bestätigen'],['operator.inspect','Betrieb einsehen'],['operator.resolve','Probleme klären'],['operator.retry','Erneut ausführen'],['configure','Einstellungen ändern'],['roles.manage','Rechte verwalten'],['targets.manage','Ziele verwalten']];
const EVENT={'team.alert':'Team-Meldung','discord.announce':'Discord-Ankündigung','creator.notify':'Nachricht an Einreicher','publication.public':'Veröffentlichungshinweis','retention.due':'Aufbewahrungsfrist'};
const EFFECT={team:'Team-Meldung',announce:'Ankündigung',poll:'Abstimmung',panel:'Einreichungs-Panel'};
let api,csrf,busy=false,epoch=0,timer;
function status(t){$('status').textContent=t;}
function stopVideos(){for(const v of document.querySelectorAll('video')){v.removeAttribute('src');v.load();}}
function reset(){stopVideos();$('content').replaceChildren();}
function signedOut(){epoch++;reset();csrf=null;status('Sitzung abgelaufen. Seite neu laden.');}
const failed=title=>{const c=card(title,chip('Nicht erreichbar','warn'));c.append(node('p','Dieser Bereich lässt sich gerade nicht laden. Beim nächsten Aktualisieren wird es erneut versucht.',{class:'hint'}));return c;};
const settle=p=>p.then(v=>({v}),e=>({e}));
function section(title,r,render){if(r.e)return failed(title);try{return render(r.v);}catch{return failed(title);}}
async function request(path,body){
 if(!path.startsWith('/community-clips/'))throw new Error('scope');
 const h={Accept:'application/json'};
 if(body!==undefined){if(!csrf)throw new Error('session');h['X-CSRF-Token']=csrf;h['Content-Type']='application/json';}
 const r=await mediaBusyGet(fetch,path,{method:body===undefined?'GET':'POST',headers:h,body:body===undefined?undefined:JSON.stringify(body),credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok){if(r.status===401)signedOut();throw new Error('HTTP '+r.status);}
 return r.status===204?null:(await r.json()).data;
}
async function mutate(path,body){
 if(busy||!csrf)return;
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
function reviewCard(title,items,canApprove,web){
 const valid=items.filter(r=>uuid(r.operation_id));
 const c=card(title,chip(String(valid.length)));
 if(!valid.length){c.append(node('p','Nichts offen. Neue Einreichungen erscheinen hier automatisch.',{class:'hint'}));return c;}
 const list=node('ul',null,{class:'list'});for(const r of valid)list.append(reviewRow(r,canApprove,web));c.append(list);return c;
}
function channelSelect(name,channels,current,optional){
 const s=node('select',null,{name});
 if(optional)s.append(node('option','Keiner',{value:''}));
 const ids=new Set(channels.map(c=>c.id));
 if(current&&!ids.has(current))s.append(node('option','Kanal nicht mehr verfügbar',{value:current}));
 for(const c of channels)s.append(node('option','#'+c.name,{value:c.id}));
 s.value=current||(optional?'':channels[0]?.id||'');
 return s;
}
function settingsCard(v,dir){
 const c=card('Einstellungen'),cfg=v.config||{},f=node('form',null,{class:'form'});
 const all=dir?.channels||[];
 const submit=channelSelect('submit',all.filter(x=>x.panel),cfg.submit_channel_id,false);
 const announce=channelSelect('announce',all,cfg.announce_channel_id,false);
 const team=channelSelect('team',all.filter(x=>x.team),cfg.team_channel_id,true);
 const license=node('input',null,{type:'url',required:'',maxlength:'500'});license.value=cfg.license_url||'';
 const hours=node('input',null,{type:'number',min:'1',max:'768',step:'1',required:''});hours.value=cfg.poll_hours??'';
 const originalBytes=Number(cfg.max_upload_bytes);
 const mb=node('input',null,{type:'number',min:'1',step:'1',required:''});mb.value=Number.isFinite(originalBytes)&&originalBytes>0?String(Math.round(originalBytes/1048576)):'';
 const initialMb=mb.value;
 const row1=node('div',null,{class:'form-row'});row1.append(labelled('Einreichungen',submit),labelled('Ankündigungen',announce),labelled('Team-Kanal',team));
 const row2=node('div',null,{class:'form-row'});row2.append(labelled('Umfragedauer in Stunden',hours),labelled('Max. Uploadgröße in MB',mb));
 f.append(row1,row2,labelled('Lizenzseite',license));
 if(!dir)f.append(node('p','Kanalliste gerade nicht verfügbar.',{class:'warn'}));
 const save=node('button','Speichern',{type:'submit',class:'b b-go'});f.append(save);
 f.onsubmit=e=>{
  e.preventDefault();
  const maxBytes=mb.value===initialMb&&Number.isSafeInteger(originalBytes)?originalBytes:Number(mb.value)*1048576;
  const body={revision:v.revision,submit_channel_id:submit.value,announce_channel_id:announce.value,team_channel_id:team.value,license_url:license.value.trim(),poll_hours:Number(hours.value),max_upload_bytes:maxBytes};
  if(!Number.isSafeInteger(body.poll_hours)||!Number.isSafeInteger(body.max_upload_bytes)||body.max_upload_bytes<=0)return status('Zahlen prüfen.');
  if(body.submit_channel_id===body.announce_channel_id)return status('Einreichungen und Ankündigungen brauchen getrennte Kanäle.');
  mutate('/community-clips/owner/config',body);
 };
 c.append(f);
 const panel=v.panel,current=panel&&panel.config_revision===v.revision;
 const line=node('div',null,{class:'line'}),left=node('span');left.append(document.createTextNode('Einreichungs-Panel '),current?chip('Aktuell','ok'):chip(panel?'Veraltet':'Fehlt','warn'));line.append(left);
 if(!current)line.append(button('Panel veröffentlichen',()=>{if(confirm('Panel in Discord aktualisieren?'))mutate('/community-clips/owner/panel',{revision:v.revision});},'b b-go'));
 c.append(line);
 if(panel&&!current){const more=node('details'),s=node('summary','Altes Panel');more.append(s,button('Altes Panel ist entfernt',()=>{if(confirm('Wurde das alte Panel in Discord wirklich gelöscht?'))mutate('/community-clips/owner/retire-panel',{});}));c.append(more);}
 return c;
}
function permissionCard(v,dir){
 if(!Number.isSafeInteger(v.revision)||!Array.isArray(v.permissions))throw new Error('Berechtigungsstand ungültig');
 const known=new Map((dir?.roles||[]).map(r=>[r.id,r.name])),actions=[...ACTIONS];
 const grants=new Map();
 for(const p of v.permissions){if(!/^[1-9][0-9]{0,19}$/.test(p.role_id)||typeof p.action!=='string')throw new Error('Berechtigungsstand ungültig');if(!actions.some(a=>a[0]===p.action))actions.push([p.action,p.action]);if(!grants.has(p.role_id))grants.set(p.role_id,new Set());grants.get(p.role_id).add(p.action);}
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
function messageLink(value){const m=/^https:\/\/(?:ptb\.|canary\.)?discord(?:app)?\.com\/channels\/(\d{1,20})\/(\d{1,20})\/(\d{1,20})\/?$/.exec(value.trim());return m&&m[1]===guild?{channel_id:m[2],message_id:m[3]}:null;}
function problemsCard(uncertain,dlq){
 if(!uncertain&&!dlq)return failed('Probleme');
 const partial=!uncertain||!dlq;uncertain=uncertain||[];dlq=dlq||[];
 const items=uncertain.filter(r=>typeof r.operation==='string'&&Number.isSafeInteger(r.generation)),failed=dlq.filter(r=>uuid(r.event_id));
 const total=items.length+failed.length;
 const c=card('Probleme',total?chip(String(total),'bad'):partial?chip('Unvollständig','warn'):chip('Keine','ok'));
 if(partial)c.append(node('p','Ein Teil der Problemliste lässt sich gerade nicht laden.',{class:'warn'}));
 if(!total){if(!partial)c.append(node('p','Alles läuft. Keine unklaren Discord-Nachrichten und keine fehlgeschlagenen Aufträge.',{class:'hint'}));return c;}
 const list=node('ul',null,{class:'list'});
 for(const r of items){
  const li=node('li'),kind=EFFECT[r.operation.split(':')[0]]||'Discord-Nachricht';
  const line=node('div',null,{class:'line'});line.append(node('span',kind+' · '+when(r.updated_at)),chip('Unklar, ob gesendet','warn'));
  const link=node('input',null,{type:'url',placeholder:'Link zur Nachricht in Discord','aria-label':'Link zur Nachricht'});
  const act=node('div',null,{class:'row-actions'});act.append(link,button('Nachricht ist da',()=>{const ids=messageLink(link.value);if(!ids)return status('Bitte einen Nachrichtenlink aus diesem Server einfügen.');mutate('/community-clips/owner/reconcile',{operation:r.operation,generation:r.generation,...ids});}));
  li.append(line,act);list.append(li);
 }
 for(const r of failed){
  const li=node('li'),line=node('div',null,{class:'line'});
  line.append(node('span',(EVENT[r.event_type]||'Auftrag')+' · '+when(r.occurred_at)),chip(r.attempts+' Versuche fehlgeschlagen','bad'));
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
  out.push(section('Discord',r,v=>reviewCard('Discord',v.items||[],cap.approve===true,false)));
  const w=await web;if(n!==epoch)return null;
  out.push(w?reviewCard('Website',w.items||[],cap.approve===true,true):card('Website',chip('Nicht erreichbar','warn')));
 }
 if(votes){const r=await votes;if(n!==epoch)return null;out.push(section('Abstimmungen',r,v=>{const holder=node('div');mountVoteManagement(holder,v,{mutate});return [...holder.children];}));}
 return out.flat();
}
async function loadOwner(cap,n){
 const dir=cap.configure||cap.roles_manage?optional('/community-clips/owner/directory'):Promise.resolve(null);
 const cfg=cap.configure?[settle(request('/community-clips/owner/config')),optional('/community-clips/owner/uncertain'),optional('/community-clips/owner/dlq')]:null;
 const perm=cap.roles_manage?settle(request('/community-clips/owner/permissions')):null;
 const d=await dir;if(n!==epoch)return null;
 const out=[];
 if(cfg){
  const [v,e,q]=await Promise.all(cfg);if(n!==epoch)return null;
  out.push(problemsCard(e?e.items||[]:null,q?q.items||[]:null),section('Einstellungen',v,x=>settingsCard(x,d)));
 }
 if(perm){const r=await perm;if(n!==epoch)return null;out.push(section('Rechte',r,x=>permissionCard(x,d)));}
 return out;
}
async function refresh(){
 if(busy)return;const n=++epoch;csrf=null;
 try{
  const boot=await api.request('/dashboard');
  if(n!==epoch)return;
  if(boot.guild_id!==guild||!boot.capabilities||!boot.csrf_token)throw new Error('denied');
  csrf=boot.csrf_token;const cap=boot.capabilities;
  $('operations').replaceChildren(...studioTabs(cap,guild,ownerMode?'owner':'review'));
  $('title').textContent=ownerMode?'Owner':'Prüfen';
  const allowed=ownerMode?(cap.configure||cap.roles_manage):(boot.enabled&&(cap.review||cap.vote===true));
  if(!allowed){reset();status(ownerMode?'Dieser Bereich ist nur für den Owner.':'Für das Prüfen fehlt dir die Berechtigung.');return;}
  const cards=ownerMode?await loadOwner(cap,n):await loadReview(cap,n);
  if(!cards||n!==epoch)return;
  stopVideos();$('content').replaceChildren(...cards);
 }catch(e){if(n!==epoch)return;if(e?.status===401)signedOut();else status($('content').children.length?'Aktualisierung fehlgeschlagen. Angezeigt wird der letzte Stand.':'Laden fehlgeschlagen. Seite neu laden.');}
}
const engaged=()=>$('content').contains(document.activeElement)||!!document.querySelector('#content video,#content input:checked');
const poll=async()=>{if(!ownerMode&&!busy&&!document.hidden&&!engaged())await refresh();timer=setTimeout(poll,25000);};
if(guild){api=new Client(guild);document.addEventListener('visibilitychange',()=>{if(document.hidden){epoch++;stopVideos();}else refresh();});addEventListener('pagehide',()=>{epoch++;clearTimeout(timer);});await refresh();timer=setTimeout(poll,25000);}
else status('Ungültiger Community-Pfad');
