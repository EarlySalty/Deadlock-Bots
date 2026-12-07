const $=id=>document.getElementById(id);
const el=(tag,t,attrs={})=>{const x=document.createElement(tag);if(t!=null)x.textContent=String(t);for(const [k,v] of Object.entries(attrs))x.setAttribute(k,v);return x;};
const chip=(t,tone)=>el('span',t,tone?{class:'chip','data-tone':tone}:{class:'chip'});
const ISSUE={dead_letters:'Fehlgeschlagene Aufträge',rights_incidents:'Offene Rechte-Sperren',uncertain:'Veröffentlichungen mit unklarem Stand',rights_gate:'Rechteprüfung hängt',visibility:'Sichtbarkeit nicht bestätigt',storage_budget:'Speicher fast voll',storage_unavailable:'Speicher nicht erreichbar',scan_unavailable:'Virenscan nicht verfügbar',unscanned_media:'Dateien noch nicht gescannt',quarantined_media:'Dateien in Quarantäne'};
const KIND={'grant.revoked':'Rechte zurückgezogen','clip.blocked':'Clip gesperrt','project.blocked':'Projekt gesperrt','publication.failed':'Veröffentlichung fehlgeschlagen','publication.uncertain':'Veröffentlichung unklar','rights.incident':'Rechte-Sperre','operations.alert':'Betriebsproblem'};
const DELIVERY={uncertain:['Zustellung unklar','warn'],dead_letter:['Nicht zugestellt','bad'],pending:['Wird zugestellt',null]};
const guild=/^[1-9][0-9]{0,19}$/.test($('team').dataset.guild)?$('team').dataset.guild:null;
let busy=false,again=false,acking=false,note='',epoch=0,timer,loop=0;
async function req(path,method='GET',csrf){
 const headers={Accept:'application/json'};
 if(csrf)headers['X-CSRF-Token']=csrf;
 const r=await fetch('/community-clips/'+path,{method,headers,credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok)throw new Error('HTTP '+r.status);
 return r.status===204?null:await r.json();
}
const when=v=>{const d=new Date(v);return Number.isNaN(d.getTime())?'':d.toLocaleString('de-DE',{day:'numeric',month:'numeric',year:'numeric',hour:'2-digit',minute:'2-digit'})+' Uhr';};
const gb=v=>{const n=Number(v);return Number.isFinite(n)?(n/1073741824).toLocaleString('de-DE',{maximumFractionDigits:1})+' GB':'';};
function tabs(cap,enabled){
 if(!guild)return;
 const base='/community-clips/'+guild+'/',on=enabled===true;
 const list=[['Studio',base,on&&cap.read],['Prüfen',base+'ops.html',on&&(cap.review||cap.vote)],['Team','/community-clips/team/',cap.team_read],['Owner',base+'ops.html?owner',cap.configure||cap.roles_manage]];
 $('operations').replaceChildren(...list.filter(t=>t[2]===true).map(([label,href])=>{const a=el('a',label,{href});if(label==='Team')a.setAttribute('aria-current','page');return a;}));
}
async function loadTabs(){
 if(!guild)return;
 try{const r=await fetch('/api/community-clips/v1/guilds/'+guild+'/dashboard',{headers:{Accept:'application/json'},credentials:'same-origin',cache:'no-store',redirect:'error'});if(!r.ok)return;const j=await r.json();if(j?.data?.capabilities)tabs(j.data.capabilities,j.data.enabled);}catch{}
}
function reset(){for(const id of ['state','issues','health','count','alerts'])$(id).replaceChildren();}
function fact(label,value,extra){const d=el('div');d.append(el('dt',label),el('dd',value));if(extra)d.append(extra);return d;}
function renderHealth(data){
 const issues=(data.active_issues||[]).filter(k=>ISSUE[k]);
 $('state').append(issues.length?chip(issues.length===1?'1 Problem':issues.length+' Probleme','bad'):chip('Alles in Ordnung','ok'));
 if(issues.length){const ul=el('ul',null,{class:'chips'});for(const k of issues){const li=el('li');li.append(chip(ISSUE[k],'bad'));ul.append(li);}$('issues').append(ul);}
 const h=data.health||{},s=data.storage||{};
 $('health').append(fact('In Warteschlange',h.queue_pending??0),fact('Fehlgeschlagen',h.dead_letters??0),fact('Veröffentlichung unklar',h.uncertain??0));
 const used=Number(s.guild_reserved_bytes),total=Number(s.guild_budget_bytes);
 if(Number.isFinite(used)&&total>0){
  const share=Math.min(1,used/total),m=el('div',null,{class:'meter','data-tone':share>=0.9?'warn':'ok',role:'img','aria-label':Math.round(share*100)+' Prozent belegt'}),bar=el('span');bar.style.width=(share*100).toFixed(1)+'%';m.append(bar);
  $('health').append(fact('Speicher',gb(used)+' von '+gb(total),m));
 }
}
function renderAlerts(data,csrf){
 const open=data.alerts.filter(a=>!a.acknowledged_at),done=data.alerts.filter(a=>a.acknowledged_at);
 const total=Number.isSafeInteger(data.health?.unacknowledged)?data.health.unacknowledged:open.length;
 $('count').append(total?chip(total+' offen','warn'):chip('Keine offen'));
 if(!data.alerts.length){const li=el('li');li.append(el('p','Keine Meldungen. Neue Meldungen erscheinen hier automatisch.',{class:'hint'}));$('alerts').append(li);return;}
 for(const a of [...open,...done]){
  const li=el('li'),line=el('div',null,{class:'line'}),text=el('span');
  text.append(el('strong',ISSUE[a.code]||KIND[a.kind]||'Meldung'),document.createTextNode(' · '+when(a.created_at)));
  const right=el('div',null,{class:'row-actions'});
  const d=DELIVERY[a.delivery];if(d)right.append(chip(d[0],d[1]));
  if(a.acknowledged_at)right.append(chip('Gesehen','ok'));
  else if(data.can_ack===true){
   const b=el('button','Gesehen',{type:'button',class:'b'});
   b.onclick=async()=>{
    if(acking||document.hidden||!b.isConnected)return;
    acking=true;b.disabled=true;
    try{await req('team/inbox/'+encodeURIComponent(a.alert_id)+'/ack','POST',csrf);}
    catch{note='Konnte nicht gespeichert werden. Bitte erneut versuchen.';$('status').textContent=note;}
    finally{acking=false;await refresh();}
   };
   right.append(b);
  }
  line.append(text,right);li.append(line);$('alerts').append(li);
 }
}
async function refresh(){
 if(document.hidden)return;
 if(busy){again=true;return;}
 busy=true;again=false;const n=++epoch;
 try{
  const [{csrf_token},{data}]=await Promise.all([req('studio/session'),req('team/inbox')]);
  if(n!==epoch||document.hidden)return;
  reset();$('status').textContent=note;renderHealth(data);renderAlerts(data,csrf_token);
 }catch{if(n===epoch){reset();$('status').textContent='Team-Bereich gerade nicht erreichbar.';}}
 finally{busy=false;if(again)refresh();}
}
const dismiss=()=>{if(!note)return;if($('status').textContent===note)$('status').textContent='';note='';};
for(const type of ['pointerdown','keydown'])addEventListener(type,dismiss,{capture:true});
document.addEventListener('visibilitychange',()=>{if(document.hidden){epoch++;reset();}else refresh();});
const poll=async t=>{if(t!==loop)return;await refresh();if(t===loop)timer=setTimeout(()=>poll(t),25000);};
const start=()=>{clearTimeout(timer);poll(++loop);};
addEventListener('pagehide',()=>{epoch++;loop++;clearTimeout(timer);reset();});
addEventListener('pageshow',e=>{if(e.persisted)start();});
loadTabs();
start();
