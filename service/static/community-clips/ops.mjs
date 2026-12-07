import {Client,uuid} from './api.mjs';
import {mediaBusyGet} from './delta_web_media_retry.mjs';
import {mountVoteManagement} from './delta_web_vote_manage.mjs';
const $=id=>document.getElementById(id);
const node=(tag,t,attrs={})=>{const e=document.createElement(tag);if(t!=null)e.textContent=String(t);for(const [k,v] of Object.entries(attrs))e.setAttribute(k,v);return e;};
const button=(t,f)=>{const b=node('button',t,{type:'button'});b.onclick=f;return b;};
const field=(label,value='',attrs={})=>{const l=node('label',label),e=node('input',null,attrs);e.value=value;l.append(e);return [l,e];};
const guild=location.pathname.match(/^\/community-clips\/([1-9][0-9]{0,19})\/ops\.html$/)?.[1];
let api,csrf,busy=false,epoch=0;
function status(t){$('status').textContent=t;}
function reset(){for(const v of document.querySelectorAll('video')){v.removeAttribute('src');v.load();}for(const id of ['reviews','config','effects','dlq'])$(id).replaceChildren();$('review').hidden=true;$('owner').hidden=true;}
async function request(path,body){
 if(!path.startsWith('/community-clips/'))throw new Error('scope');
 const h={Accept:'application/json'};
 if(body!==undefined){if(!csrf)throw new Error('session');h['X-CSRF-Token']=csrf;h['Content-Type']='application/json';}
 const r=await mediaBusyGet(fetch,path,{method:body===undefined?'GET':'POST',headers:h,body:body===undefined?undefined:JSON.stringify(body),credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok){if([401,403].includes(r.status)){reset();csrf=null;}throw new Error('HTTP '+r.status);}
 return r.status===204?null:(await r.json()).data;
}
async function mutate(path,body){
 if(busy||!csrf)return;
 busy=true;for(const b of document.querySelectorAll('button'))b.disabled=true;
 try{await request(path,body);status('Server hat die Änderung bestätigt.');}
 catch(e){status('Anfrage fehlgeschlagen oder Ergebnis ungewiss. Kein automatischer erneuter Versand. '+e.message);}
 finally{busy=false;await refresh();}
}
function review(items,canApprove,web=false){
 const prefix=web?'/community-clips/review/web/':'/community-clips/review/';
 $('review').hidden=false;const out=$('reviews');
 out.append(node('h3',web?'Website-Einreichungen':'Native Discord-Einreichungen'));
 if(!items.length)out.append(node('p','Keine offenen Einreichungen.'));
 for(const r of items){if(!uuid(r.operation_id))continue;const row=node('article'),path=prefix+r.operation_id;
 row.append(node('p','Vorgang '+r.operation_id+' · '+(r.reviewed?'Spiel bereits geprüft; Verarbeitung fortsetzen':'Spielprüfung erforderlich')));
 if(!r.committed){row.append(button('Quarantäne-Vorschau laden',()=>{const v=node('video',null,{controls:'',preload:'none'});v.src=path+'/preview';v.onerror=()=>status('Vorschau nicht verfügbar; keine Freigabe.');row.append(v);}));
 }
 if(!canApprove){out.append(row);continue;}
 if(web&&r.reviewed){row.append(node('p','Spiel geprüft; Creator muss die Einreichung abschließen.'));out.append(row);continue;}
 if(r.reviewed||r.committed){row.append(button('Denselben Vorgang fortsetzen',()=>mutate(path+'/approve',{confirmed_deadlock:false})));}
 else{const [l,e]=field('Ich habe die Vorschau geprüft und Deadlock bestätigt','',{type:'checkbox'});row.append(l,button('Bestätigen und Einreichung fortsetzen',()=>{if(e.checked&&confirm('Deadlock-Spielzuordnung ausdrücklich bestätigen?'))mutate(path+'/approve',{confirmed_deadlock:true});}));}
 out.append(row);
 }
}
function owner(v,uncertain,dlq){
 $('owner').hidden=false;const out=$('config'),c=v.config||{},f=node('form');
 const fields=[['submit_channel_id','Einreichungskanal-ID'],['announce_channel_id','Ankündigungskanal-ID'],['team_channel_id','Privater Team-Kanal (optional)'],['license_url','Lizenz-URL'],['poll_hours','Poll-Stunden'],['max_upload_bytes','Max. Upload-Bytes']];
 const entries={};for(const [k,label] of fields){const [l,e]=field(label,c[k]??'',k==='team_channel_id'?{}:{required:''});f.append(l);entries[k]=e;}
 const save=node('button','Konfiguration speichern',{type:'submit'});f.append(save);
 f.onsubmit=e=>{e.preventDefault();const b={revision:v.revision};for(const [k] of fields)b[k]=['poll_hours','max_upload_bytes'].includes(k)?Number(entries[k].value):entries[k].value.trim();if(!Number.isSafeInteger(b.poll_hours)||!Number.isSafeInteger(b.max_upload_bytes))return status('Zahlen prüfen.');mutate('/community-clips/owner/config',b);};
 out.append(f,button('Panel für aktuelle Revision veröffentlichen',()=>{if(confirm('Panel aktualisieren?'))mutate('/community-clips/owner/panel',{revision:v.revision});}),button('Entferntes altes Panel bestätigen',()=>{if(confirm('Altes Panel wurde tatsächlich entfernt?'))mutate('/community-clips/owner/retire-panel',{});}));
 const effects=$('effects');effects.append(node('h3','Ungewisse Discord-Effekte'));
 for(const r of uncertain){const x=node('article'),[cl,ch]=field('Nachgewiesene Kanal-ID'),[ml,m]=field('Nachgewiesene Nachrichten-ID');x.append(node('p',r.operation+' · Generation '+r.generation),cl,ml,button('Vorhandene Nachricht verifizieren',()=>{if(/^\d{1,20}$/.test(ch.value)&&/^\d{1,20}$/.test(m.value))mutate('/community-clips/owner/reconcile',{operation:r.operation,generation:r.generation,channel_id:ch.value,message_id:m.value});}));effects.append(x);}
 const q=$('dlq');q.append(node('h3','Dead Letter Queue'));for(const r of dlq){if(!uuid(r.event_id))continue;const x=node('article');x.append(node('p',r.event_type+' · '+r.event_id+' · '+r.attempts+' Versuche'),button('Sicher erneut einreihen',()=>{if(confirm('Nur diesen fehlgeschlagenen Vorgang erneut einreihen? Ungewisse Zustellungen bleiben gesperrt.'))mutate('/community-clips/owner/dlq/'+r.event_id+'/retry',{generation:r.generation});}));q.append(x);}
}
function permissionEditor(v){
 if(!Number.isSafeInteger(v.revision)||!Array.isArray(v.permissions))throw new Error('Berechtigungsstand ungültig');
 $('owner').hidden=false;
 const box=node('section'),form=node('form'),rows=node('div'),actions=['read','edit','review','export','upload','approve','schedule','publish','vote.manage','incident','operator.inspect','operator.resolve','operator.retry','team.read','team.ack'];
 box.append(node('h3','Explizite Rollenberechtigungen'),node('p','Nur die aufgeführten Rollen/Aktionen werden gespeichert. Der Server prüft die Rollen der Community und die Revision.'));
 function add(role='',action='read'){
  const row=node('div'),[label,input]=field('Rollen-ID',role,{required:'',pattern:'[1-9][0-9]{0,19}'}),select=node('select');
  for(const a of actions){const o=node('option',a,{value:a});select.append(o);}select.value=action;
  row.append(label,select,button('Entfernen',()=>row.remove()));rows.append(row);
 }
 for(const p of v.permissions){if(!/^[1-9][0-9]{0,19}$/.test(p.role_id)||!actions.includes(p.action))throw new Error('Berechtigungsstand ungültig');add(p.role_id,p.action);}
 form.append(rows,button('Rolle/Aktion ergänzen',()=>{if(rows.children.length<256)add();}),node('button','Berechtigungen ersetzen',{type:'submit'}));
 form.onsubmit=e=>{e.preventDefault();const permissions=[...rows.children].map(r=>({role_id:r.querySelector('input').value,action:r.querySelector('select').value}));if(confirm('Vollständige Rollenberechtigungen ersetzen?'))mutate('/community-clips/owner/permissions',{revision:v.revision,permissions});};
 box.append(form);$('config').append(box);
}
async function refresh(){
 if(busy)return;const n=++epoch;reset();csrf=null;$('refresh').disabled=true;
 try{
 const boot=await api.request('/dashboard');
 if(n!==epoch)return;
 if(boot.guild_id!==guild||!boot.capabilities||!boot.csrf_token)throw new Error('Keine Bearbeitungsberechtigung');
 csrf=boot.csrf_token;
 if(boot.enabled&&boot.capabilities.review){
  const rows=await request('/community-clips/review');if(n!==epoch)return;review(rows.items,boot.capabilities.approve===true);
  try{const web=await request('/community-clips/review/web');if(n!==epoch)return;review(web.items,boot.capabilities.approve===true,true);}
  catch(e){if(!csrf||n!==epoch)return;status('Website-Prüfung nicht verfügbar: '+e.message);}
 }
 if(boot.capabilities.configure){const [v,e,q]=await Promise.all([request('/community-clips/owner/config'),request('/community-clips/owner/uncertain'),request('/community-clips/owner/dlq')]);if(n===epoch)owner(v,e.items,q.items);}
 if(boot.capabilities.roles_manage){const v=await request('/community-clips/owner/permissions');if(n===epoch)permissionEditor(v);}
 if(boot.enabled&&boot.capabilities.vote===true){const v=await request('/community-clips/studio/vote/api/contests');if(n===epoch){$('owner').hidden=false;mountVoteManagement($('config'),v,{mutate});}}
 }catch(e){if(n===epoch){reset();csrf=null;status(e.message);}}finally{$('refresh').disabled=false;document.dispatchEvent(new Event('ccs-ops-refreshed'));}
}
if(guild){api=new Client(guild);$('refresh').onclick=refresh;document.addEventListener('visibilitychange',()=>{if(document.hidden){epoch++;reset();csrf=null;}else refresh();});await refresh();}
else status('Ungültiger Community-Pfad');
