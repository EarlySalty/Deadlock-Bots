import {Client,uuid} from './api.mjs';
import {mediaBusyGet} from './delta_web_media_retry.mjs';
import {mountVoteManagement} from './delta_web_vote_manage.mjs';
const $=id=>document.getElementById(id);
const node=(tag,t,attrs={})=>{const e=document.createElement(tag);if(t!=null)e.textContent=String(t);for(const [k,v] of Object.entries(attrs))e.setAttribute(k,v);return e;};
const button=(t,f)=>{const b=node('button',t,{type:'button'});b.onclick=f;return b;};
const field=(label,value='',attrs={})=>{const l=node('label',label),e=node('input',null,attrs);e.value=value;l.append(e);return [l,e];};
const guild=location.pathname.match(/^\/community-clips\/([1-9][0-9]{0,19})\/ops\.html$/)?.[1];
const ACTIONS=['read','edit','review','export','upload','approve','schedule','publish','vote.manage','incident','operator.inspect','operator.resolve','operator.retry','team.read','team.ack','configure','roles.manage','targets.manage'];
let api,csrf,busy=false,epoch=0;
class HttpError extends Error{constructor(status){super('HTTP '+status);this.status=status;}}
function status(t){$('status').textContent=t;}
function slot(id,parent){if(!$(id))$(parent).append(node('div',null,{id}));}
function stopVideos(){for(const v of document.querySelectorAll('video')){v.removeAttribute('src');v.load();}}
function signedOut(){epoch++;stopVideos();csrf=null;for(const id of ['reviews','config','effects','dlq','permissions','votes'])$(id)?.replaceChildren();$('review').hidden=true;$('owner').hidden=true;}
function pending(id,label){const e=$(id);if(!e.childElementCount)e.replaceChildren(node('p',label+' wird geladen …',{class:'skeleton'}));e.setAttribute('aria-busy','true');}
function failed(id,heading,e){$(id).replaceChildren(node('h3',heading),node('p',heading+' konnte nicht geladen werden ('+e.message+'). „Serverstand prüfen“ lädt den Bereich erneut.',{role:'alert'}));}
function settled(id){$(id).removeAttribute('aria-busy');}
async function request(path,body){
 if(!path.startsWith('/community-clips/'))throw new Error('scope');
 const h={Accept:'application/json'};
 if(body!==undefined){if(!csrf)throw new Error('session');h['X-CSRF-Token']=csrf;h['Content-Type']='application/json';}
 const r=await mediaBusyGet(fetch,path,{method:body===undefined?'GET':'POST',headers:h,body:body===undefined?undefined:JSON.stringify(body),credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok)throw new HttpError(r.status);
 return r.status===204?null:(await r.json()).data;
}
async function mutate(path,body){
 if(busy||!csrf)return;
 busy=true;for(const b of document.querySelectorAll('button'))b.disabled=true;
 try{await request(path,body);status('Server hat die Änderung bestätigt.');}
 catch(e){if(e.status===401)signedOut();status('Anfrage fehlgeschlagen oder Ergebnis ungewiss. Kein automatischer erneuter Versand. '+e.message);}
 finally{busy=false;for(const b of document.querySelectorAll('button'))b.disabled=false;await refresh();}
}
function reviewList(items,canApprove,web){
 const prefix=web?'/community-clips/review/web/':'/community-clips/review/';
 const out=[node('h3',web?'Website-Einreichungen':'Native Discord-Einreichungen')];
 if(!items.length)out.push(node('p','Keine offenen Einreichungen.'));
 for(const r of items){if(!uuid(r.operation_id))continue;const row=node('article'),path=prefix+r.operation_id;
 row.append(node('p','Vorgang '+r.operation_id+' · '+(r.reviewed?'Spiel bereits geprüft; Verarbeitung fortsetzen':'Spielprüfung erforderlich')));
 if(!r.committed){row.append(button('Quarantäne-Vorschau laden',()=>{const v=node('video',null,{controls:'',preload:'none'});v.src=path+'/preview';v.onerror=()=>status('Vorschau nicht verfügbar; keine Freigabe.');row.append(v);}));}
 if(!canApprove){out.push(row);continue;}
 if(web&&r.reviewed){row.append(node('p','Spiel geprüft; Creator muss die Einreichung abschließen.'));out.push(row);continue;}
 if(r.reviewed||r.committed){row.append(button('Denselben Vorgang fortsetzen',()=>mutate(path+'/approve',{confirmed_deadlock:false})));}
 else{const [l,e]=field('Ich habe die Vorschau geprüft und Deadlock bestätigt','',{type:'checkbox'});row.append(l,button('Bestätigen und Einreichung fortsetzen',()=>{if(e.checked&&confirm('Deadlock-Spielzuordnung ausdrücklich bestätigen?'))mutate(path+'/approve',{confirmed_deadlock:true});}));}
 out.push(row);
 }
 return out;
}
function configForm(v){
 const c=v.config||{},f=node('form');
 const fields=[['submit_channel_id','Einreichungskanal-ID'],['announce_channel_id','Ankündigungskanal-ID'],['team_channel_id','Privater Team-Kanal (optional)'],['license_url','Lizenz-URL'],['poll_hours','Poll-Stunden'],['max_upload_bytes','Max. Upload-Bytes']];
 const entries={};for(const [k,label] of fields){const [l,e]=field(label,c[k]??'',k==='team_channel_id'?{}:{required:''});f.append(l);entries[k]=e;}
 f.append(node('button','Konfiguration speichern',{type:'submit'}));
 f.onsubmit=e=>{e.preventDefault();const b={revision:v.revision};for(const [k] of fields)b[k]=['poll_hours','max_upload_bytes'].includes(k)?Number(entries[k].value):entries[k].value.trim();if(!Number.isSafeInteger(b.poll_hours)||!Number.isSafeInteger(b.max_upload_bytes))return status('Zahlen prüfen.');mutate('/community-clips/owner/config',b);};
 return [f,button('Panel für aktuelle Revision veröffentlichen',()=>{if(confirm('Panel aktualisieren?'))mutate('/community-clips/owner/panel',{revision:v.revision});}),button('Entferntes altes Panel bestätigen',()=>{if(confirm('Altes Panel wurde tatsächlich entfernt?'))mutate('/community-clips/owner/retire-panel',{});})];
}
function effectsList(items){
 const out=[node('h3','Ungewisse Discord-Effekte')];
 if(!items.length)out.push(node('p','Keine ungewissen Discord-Effekte. Alle Discord-Aktionen sind bestätigt.'));
 for(const r of items){const x=node('article'),[cl,ch]=field('Nachgewiesene Kanal-ID'),[ml,m]=field('Nachgewiesene Nachrichten-ID');x.append(node('p',r.operation+' · Generation '+r.generation),cl,ml,button('Vorhandene Nachricht verifizieren',()=>{if(/^\d{1,20}$/.test(ch.value)&&/^\d{1,20}$/.test(m.value))mutate('/community-clips/owner/reconcile',{operation:r.operation,generation:r.generation,channel_id:ch.value,message_id:m.value});}));out.push(x);}
 return out;
}
function dlqList(items){
 const out=[node('h3','Dead Letter Queue')];
 const rows=items.filter(r=>uuid(r.event_id));
 if(!rows.length)out.push(node('p','Die Dead Letter Queue ist leer. Es gibt keine fehlgeschlagenen Vorgänge.'));
 for(const r of rows){const x=node('article');x.append(node('p',r.event_type+' · '+r.event_id+' · '+r.attempts+' Versuche'),button('Sicher erneut einreihen',()=>{if(confirm('Nur diesen fehlgeschlagenen Vorgang erneut einreihen? Ungewisse Zustellungen bleiben gesperrt.'))mutate('/community-clips/owner/dlq/'+r.event_id+'/retry',{generation:r.generation});}));out.push(x);}
 return out;
}
function permissionEditor(v){
 if(!Number.isSafeInteger(v.revision)||!Array.isArray(v.permissions))throw new Error('Berechtigungsstand ungültig');
 const box=node('section'),form=node('form'),rows=node('div');
 box.append(node('h3','Explizite Rollenberechtigungen'),node('p','Nur die aufgeführten Rollen/Aktionen werden gespeichert. Der Server prüft die Rollen der Community und die Revision.'));
 function add(role='',action='read'){
  const row=node('div'),[label,input]=field('Rollen-ID',role,{required:'',pattern:'[1-9][0-9]{0,19}'}),select=node('select');
  const options=ACTIONS.includes(action)?ACTIONS:[...ACTIONS,action];
  for(const a of options){select.append(node('option',a,{value:a}));}select.value=action;
  row.append(label,select,button('Entfernen',()=>row.remove()));rows.append(row);
 }
 if(!v.permissions.length)rows.append(node('p','Noch keine Rollenberechtigungen gespeichert.'));
 for(const p of v.permissions){if(typeof p.role_id==='string'&&typeof p.action==='string')add(p.role_id,p.action);}
 form.append(rows,button('Rolle/Aktion ergänzen',()=>{rows.querySelector(':scope > p')?.remove();if(rows.children.length<256)add();}),node('button','Berechtigungen ersetzen',{type:'submit'}));
 form.onsubmit=e=>{e.preventDefault();const permissions=[...rows.querySelectorAll(':scope > div')].map(r=>({role_id:r.querySelector('input').value,action:r.querySelector('select').value}));if(confirm('Vollständige Rollenberechtigungen ersetzen?'))mutate('/community-clips/owner/permissions',{revision:v.revision,permissions});};
 box.append(form);return [box];
}
function votes(v){const box=node('div');mountVoteManagement(box,v,{mutate});return [...box.childNodes];}
async function section(n,id,heading,load,render){
 pending(id,heading);
 try{const data=await load();if(n!==epoch)return;$(id).replaceChildren(...render(data));}
 catch(e){if(n!==epoch)return;if(e.status===401){signedOut();status('Sitzung abgelaufen. Bitte neu anmelden.');return;}failed(id,heading,e);}
 finally{if(n===epoch)settled(id);}
}
async function refresh(){
 if(busy)return;const n=++epoch;$('refresh').disabled=true;
 try{
 const boot=await api.request('/dashboard');
 if(n!==epoch)return;
 if(boot.guild_id!==guild||!boot.capabilities||!boot.csrf_token)throw new Error('Keine Bearbeitungsberechtigung');
 csrf=boot.csrf_token;const cap=boot.capabilities,approve=cap.approve===true,jobs=[];
 const reviewing=boot.enabled&&cap.review;$('review').hidden=!reviewing;
 if(reviewing){
  slot('reviews-native','reviews');slot('reviews-web','reviews');
  jobs.push(section(n,'reviews-native','Native Discord-Einreichungen',()=>request('/community-clips/review'),d=>reviewList(d.items,approve,false)));
  jobs.push(section(n,'reviews-web','Website-Einreichungen',()=>request('/community-clips/review/web'),d=>reviewList(d.items,approve,true)));
 }
 const owner=cap.configure||cap.roles_manage||(boot.enabled&&cap.vote===true);$('owner').hidden=!owner;
 slot('permissions','owner');slot('votes','owner');
 if(cap.configure){
  jobs.push(section(n,'config','Konfiguration',()=>request('/community-clips/owner/config'),configForm));
  jobs.push(section(n,'effects','Ungewisse Discord-Effekte',()=>request('/community-clips/owner/uncertain'),d=>effectsList(d.items)));
  jobs.push(section(n,'dlq','Dead Letter Queue',()=>request('/community-clips/owner/dlq'),d=>dlqList(d.items)));
 }else for(const id of ['config','effects','dlq'])$(id).replaceChildren();
 if(cap.roles_manage)jobs.push(section(n,'permissions','Explizite Rollenberechtigungen',()=>request('/community-clips/owner/permissions'),permissionEditor));
 else $('permissions').replaceChildren();
 if(boot.enabled&&cap.vote===true)jobs.push(section(n,'votes','Website-Abstimmungen',()=>request('/community-clips/studio/vote/api/contests'),votes));
 else $('votes').replaceChildren();
 await Promise.all(jobs);
 }catch(e){if(n!==epoch)return;if(e.status===401||e.message==='Keine Bearbeitungsberechtigung')signedOut();status(e.message);}
 finally{$('refresh').disabled=false;}
}
if(guild){api=new Client(guild);$('refresh').onclick=refresh;document.addEventListener('visibilitychange',()=>{if(document.hidden){epoch++;stopVideos();}else refresh();});await refresh();}
else status('Ungültiger Community-Pfad');
