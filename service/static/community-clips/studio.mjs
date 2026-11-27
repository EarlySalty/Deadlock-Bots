import {mountPublicationControl} from './delta_web_control.mjs';
import {Client,ApiError,guildFromPath,uuid,revision,mayEdit,usable,ordered,reorder,publishBody,description,transfer} from './api.mjs';

const $=id=>document.getElementById(id);
const node=(tag,text,attrs={})=>{const e=document.createElement(tag);if(text!==undefined&&text!==null)e.textContent=String(text);for(const [k,v] of Object.entries(attrs)){if(v!==undefined&&v!==null)e.setAttribute(k,String(v));}return e;};
const button=(label,fn,disabled=false)=>{const b=node('button',label,{type:'button'});b.disabled=disabled;b.addEventListener('click',fn);return b;};
const control=(label,e)=>{const l=node('label',label);if(!e.hasAttribute('aria-label'))e.setAttribute('aria-label',label);l.append(e);return l;};
const check=(label,checked=false)=>{const e=node('input',null,{type:'checkbox'});e.checked=checked;const l=control(label,e);l.classList.add('check');return [l,e];};
const input=(type,value='',attrs={})=>{const e=node('input',null,{type,...attrs});e.value=value;return e;};
const select=(values,current='')=>{const e=node('select');for(const v of values){const o=node('option',v.label??v,{value:v.value??v});e.append(o);}e.value=current;return e;};
const group=(...children)=>{const e=node('div',null,{class:'controls'});e.append(...children);return e;};
const status=(s)=>{$('status').textContent=s;};
const clear=(id)=>$(id).replaceChildren();
const st={boot:null,clips:[],projects:[],clipCursor:null,projectCursor:null,clipPages:1,projectPages:1,selected:new Set(),current:null,filters:{},query:'',context:null,busy:false,pending:null,recoveredKey:null,epoch:0,readEpoch:0,dirty:false,stale:false,mediaSessions:new Map(),itemDrafts:new Map()};
let api,events,timer,signalTimer,lastSignal=0,refreshing=0,livePending=false,liveActive=false;
const storageKey=()=> 'ccs:v1:pending:'+api.guild;
function remembered(){try{const key=sessionStorage.getItem(storageKey());return uuid(key)?key:null;}catch{return null;}}
function remember(key){try{if(key)sessionStorage.setItem(storageKey(),key);else sessionStorage.removeItem(storageKey());}catch{/* server receipt remains authoritative */}}

function canEdit(){return mayEdit(st.boot?.capabilities)&&!st.busy&&!st.pending&&!st.recoveredKey&&!st.stale;}
function canProject(){return !!st.context&&canEdit()&&mayEdit(st.boot?.capabilities,st.context.project);}
function canMedia(){return canProject()&&st.boot?.capabilities?.download===true&&st.boot?.media_ready===true;}
function problem(e){if(e instanceof ApiError){if(e.status===409)return 'Konflikt oder geänderte Rechte. Aktueller Stand geladen; Änderungen erneut prüfen.';if(e.status===401||e.status===403)return 'Zugriff oder Berechtigung fehlt.';if(e.status===404)return 'Objekt nicht verfügbar.';if(e.status===422)return 'Datei oder Eingabe nicht gültig.';return 'Anfrage fehlgeschlagen ('+e.status+').';}return 'Verbindung oder Eingabe prüfen.';}
function lockOut(){st.epoch++;st.boot=null;api.csrf=null;st.context=null;st.clips=[];st.projects=[];st.selected.clear();st.mediaSessions.clear();st.itemDrafts.clear();st.pending=null;st.recoveredKey=remembered();st.dirty=false;st.stale=false;st.current=null;st.clipPages=1;st.projectPages=1;clear('clips');clear('projects');clear('project');clear('retry');clear('operations');$('content').hidden=true;$('mode').textContent='Kein Zugriff';}
function report(e){status(problem(e));if(e instanceof ApiError&&[401,403].includes(e.status)){lockOut();}}
// Every mutation captures its original revision and key. Never replay a conflict
// against a fresh revision or silently generate another key after a lost ACK.
async function command(path,method,body,after=()=>{},key=api.key()){
  if(!st.boot?.capabilities?.edit||st.busy||st.pending||st.recoveredKey||st.stale)return false;
  st.pending={path,method,body,after,key,uncertain:false};remember(key);
  return deliver();
}
async function deliver(){
  const op=st.pending;if(!op||st.busy)return false;
  const epoch=st.epoch;st.busy=true;renderRetry();setBusy(true);
  let result,success=false,conflict=false;
  try{result=await api.mutate(op.path,op.method,op.body,op.key);if(epoch!==st.epoch)return false;st.pending=null;remember(null);st.dirty=false;success=true;status('Änderung bestätigt.');}
  catch(e){if(epoch!==st.epoch)return false;
    if(e instanceof ApiError&&e.status>=400&&e.status<500&&e.status!==429){st.pending=null;if(op.uncertain&&[401,403].includes(e.status)){st.recoveredKey=op.key;}else remember(null);st.dirty=false;conflict=e.status===409;report(e);}
    else {op.uncertain=true;status('Ergebnis ungewiss. Dieselbe Anfrage kann mit identischem Schlüssel erneut gesendet werden.');}
  }finally{st.busy=false;setBusy(false);renderRetry();}
  if(epoch!==st.epoch)return false;
  if(success){st.stale=true;disableWrites();op.after(result);await refresh(true);}
  else if(conflict){st.stale=true;disableWrites();await refresh(true);}
  else render();
  return success;
}
function setBusy(b){$('studio').setAttribute('aria-busy',String(b));for(const e of $('content').querySelectorAll('button,input,select,textarea'))if(b){e.dataset.wasDisabled=String(e.disabled);e.disabled=true;}else if(Object.hasOwn(e.dataset,'wasDisabled')){e.disabled=e.dataset.wasDisabled==='true';delete e.dataset.wasDisabled;}}
function renderRetry(){
  clear('retry');
  if(st.pending){$('retry').append(button('Ungewisse Anfrage erneut prüfen',deliver,st.busy));}
  else if(st.recoveredKey){
    $('retry').append(button('Vorherige Anfrage prüfen',()=>refresh(true)),button('Lokale Vormerkung nach Prüfung verwerfen',()=>{
      if(!window.confirm('Nur nach Prüfung des aktuellen Serverstands: Die vorherige Anfrage könnte noch verarbeitet werden. Es wird nichts erneut gesendet. Vormerkung verwerfen?'))return;
      remember(null);st.recoveredKey=null;refresh(true);
    }));
  }
}

function markDirty(){st.dirty=true;}
function editable(e,allowed){e.dataset.write='1';e.disabled=!allowed;e.addEventListener('input',markDirty);return e;}
function focusKey(){const e=document.activeElement;return e?.dataset?.focusKey||null;}
function restoreFocus(key){if(key)for(const e of $('content').querySelectorAll('[data-focus-key]'))if(e.dataset.focusKey===key&&!e.disabled){e.focus({preventScroll:true});break;}}
function keyed(e,key){e.dataset.focusKey=key;return e;}
function clipLabel(c){return c?.rights==='active'?(c.source?.title||c.credit?.name||'Clip'):'Clip (Rechte gesperrt)';}
function listPage(p){if(!Array.isArray(p?.items)||p.next_cursor!=null&&!uuid(p.next_cursor))throw new Error('list');return p;}
async function readPages(path,filters,count){let cursor=null,items=[];for(let i=0;i<count;i++){const p=listPage(await api.list(path,filters,cursor));items=mergePage(items,p.items,path==='/clips'?'clip_id':'project_id');cursor=p.next_cursor;if(!cursor)break;}return {items,next_cursor:cursor};}
function checkContext(x){if(!x?.project||x.project.guild_id!==api.guild||!uuid(x.project.project_id)||!revision(x.project.revision)||!Array.isArray(x.project.items)||!Array.isArray(x.clips)||!Array.isArray(x.publications)||!Array.isArray(x.exports)||!Array.isArray(x.uploads))throw new Error('context');return x;}
function mergePage(old,more,id){const m=new Map(old.map(x=>[x[id],x]));for(const x of more)m.set(x[id],x);return [...m.values()];}
async function refresh(force=false){
  refreshing++;
  try { return await refreshInner(force); }
  finally { refreshing--; if(livePending)queueLiveRefresh(); }
}
async function refreshInner(force=false){
  if(st.busy)return;
  const epoch=st.epoch, req=++st.readEpoch;
  try{
    const boot=await api.request('/dashboard');
    if(epoch!==st.epoch||req!==st.readEpoch)return;
    if(boot.guild_id!==api.guild||boot.enabled!==true||boot.capabilities?.read!==true||typeof boot.csrf_token!=='string'||!boot.csrf_token||!Array.isArray(boot.target_channels))throw new ApiError(403);
    api.csrf=boot.csrf_token;
    if(st.pending&&boot.capabilities.edit!==true){lockOut();status('Berechtigung geändert; ungewisse Anfrage kann nur nach erneuter Prüfung bestätigt werden.');return;}
    // An uncertain write is never replayed here, but cannot suppress fresh
    // rights/redaction reads while its receipt remains unresolved.
    const [c,p,x]=await Promise.all([readPages('/clips',st.filters,st.clipPages),readPages('/projects',{},st.projectPages),st.current?api.request('/dashboard/projects/'+st.current):null]);
    if(epoch!==st.epoch||req!==st.readEpoch)return;
    const cp=listPage(c),pp=listPage(p),ctx=x?checkContext(x):null;
    if([...cp.items,...pp.items].some(r=>r.guild_id!==api.guild))throw new ApiError(403);
    // A fresh ACL always wins. Never retain an editable form on permission loss.
    if(st.recoveredKey){const r=await api.request('/dashboard/receipts/'+st.recoveredKey);if(epoch!==st.epoch||req!==st.readEpoch)return;if(r.committed===true){remember(null);st.recoveredKey=null;status('Vorherige Änderung durch Serverbeleg bestätigt.');}else status('Vorherige Anfrage ungewiss. Serverstand prüfen; keine automatische Wiederholung.');}
    const authChanged=st.boot&&(JSON.stringify(st.boot.capabilities)!==JSON.stringify(boot.capabilities)||st.boot.media_ready!==boot.media_ready);
    const rightsChanged=st.boot&&[...st.clips,...(st.context?.clips||[])].some(old=>old.rights==='active'&&[...cp.items,...(ctx?.clips||[])].every(fresh=>fresh.clip_id!==old.clip_id||fresh.rights!=='active'));
    const changed=JSON.stringify([st.boot,st.clips,st.projects,st.context])!==JSON.stringify([boot,cp.items,pp.items,ctx]);
    st.boot=boot;
    if(!force&&!authChanged&&!rightsChanged&&st.dirty&&changed){st.stale=true;$('content').hidden=false;$('mode').textContent=boot.capabilities.edit?'Redaktion · Cutter / Mod / Owner':'Nur Lesezugriff';status('Neue Änderungen verfügbar. Entwurf bleibt sichtbar; vor dem Speichern neu laden.');disableWrites();return;}
    // Do not replace focused input or an open file/video chooser on identical polls.
    if(!force&&!authChanged&&!changed&&!st.stale)return;
    st.stale=false;st.dirty=false;
    st.clips=cp.items;st.clipCursor=cp.next_cursor;st.projects=pp.items;st.projectCursor=pp.next_cursor;st.context=ctx;
    st.selected=new Set([...st.selected].filter(id=>st.clips.some(c=>c.clip_id===id)));
    if(authChanged||rightsChanged){st.mediaSessions.clear();st.itemDrafts.clear();st.selected.clear();if(rightsChanged)status('Rechte oder Sichtbarkeit geändert. Medien und lokale Entwürfe wurden aus Sicherheitsgründen zurückgesetzt.');}
    if(ctx)for(const [k,s] of st.mediaSessions)if(s.project!==ctx.project.project_id)st.mediaSessions.delete(k);
    render();
  }catch(e){if(epoch!==st.epoch||req!==st.readEpoch)return;report(e);if(!st.boot){$('content').hidden=true;if(e.status!==401&&e.status!==403){clear('retry');$('retry').append(button('Erneut laden',()=>refresh(true)));}}else{st.stale=true;disableWrites();$('content').hidden=true;clear('operations');$('mode').textContent='Zugriff vorübergehend nicht verifiziert';}}
}
function disableWrites(){for(const e of $('content').querySelectorAll('[data-write],[data-media]'))e.disabled=true;for(const v of $('content').querySelectorAll('video')){v.removeAttribute('src');v.load();v.remove();}for(const a of $('content').querySelectorAll('a[data-media]'))a.removeAttribute('href');clear('retry');$('retry').append(button('Aktuellen Stand laden (lokalen Entwurf verwerfen)',()=>refresh(true)));}
function writeButton(label,fn,disabled){const b=button(label,fn,disabled);b.dataset.write='1';return b;}
function render(){
  if(!st.boot)return;
  const key=focusKey();$('content').hidden=false;
  $('mode').textContent=st.boot.capabilities.edit?'Redaktion · Cutter / Mod / Owner':'Nur Lesezugriff';
  clear('operations');if(st.boot.capabilities.edit)$('operations').append(node('a','Einreichungen prüfen / Owner-Werkzeuge',{href:'./ops.html'}));
  renderClips();renderProjects();renderProject();renderRetry();restoreFocus(key);
}
function renderClips(){
  clear('clips');clear('bulk');
  const visible=st.clips;
  if(!visible.length)$('clips').append(node('p','Keine Clips in dieser Ansicht.'));
  for(const c of visible){
    if(!uuid(c.clip_id)||!revision(c.revision))continue;
    const card=node('article');const active=c.rights==='active';card.append(node('h3',clipLabel(c)),node('p',[active?c.credit?.name:null,c.provider,c.editorial,c.rights,c.asset].filter(Boolean).join(' · '),{class:active?'muted':'warning'}));
    if(active&&c.source){const s=c.source;card.append(node('p',[s.created_at?new Date(s.created_at).toLocaleDateString('de-DE'):null,s.duration_ms?Math.round(s.duration_ms/1000)+' s':null,s.width&&s.height?s.width+' × '+s.height+(c.asset==='ready'?'':' (Metadaten, nativ nicht bestätigt)'):'Auflösung nicht bestätigt'].filter(Boolean).join(' · ')));}
    const [l,cb]=check('Clip auswählen',st.selected.has(c.clip_id));cb.dataset.write='1';cb.disabled=!canEdit();cb.addEventListener('change',()=>{if(cb.checked)st.selected.add(c.clip_id);else st.selected.delete(c.clip_id);renderBulk();});card.append(l);
    const buttons=group();
    if(active&&c.asset==='ready'&&st.boot.media_ready&&st.boot.capabilities.download&&!st.pending&&!st.recoveredKey){
      buttons.append(keyed(button('Vorschau laden',()=>{const v=node('video',null,{controls:'',preload:'none','aria-label':'Clip-Vorschau'});v.src=api.base+'/clips/'+c.clip_id+'/preview';v.addEventListener('error',()=>status('Vorschau nicht verfügbar oder Rechte geändert.'));card.append(v);},st.stale),c.clip_id+'preview'));buttons.lastChild.dataset.media='1';
    }
    for(const [action,label] of [['save','Aufheben'],['reject','Aussortieren'],['restore','Zurück in Eingang']]){
      buttons.append(keyed(writeButton(label,()=>command('/clips/'+c.clip_id+'/actions','POST',{action,revision:c.revision}),!canEdit()||!active),c.clip_id+action));
    }
    if(st.boot.capabilities.incident===true&&active){buttons.append(writeButton('Rechte sperren',()=>{if(window.confirm('Clip im Incident-Verfahren sperren? Unveröffentlichte Verwendungen werden blockiert.'))command('/clips/'+c.clip_id+'/actions','POST',{action:'block',revision:c.revision});},!canEdit()));}
    if(active){
      if(c.project_uses||c.public_uses)card.append(node('p','Mehrfachverwendung prüfen: '+(c.project_uses||0)+' Projekte, '+(c.public_uses||0)+' öffentliche Veröffentlichungen',{class:'warning'}));
      card.append(node('p',(c.tags||[]).join(' · ')),node('p',c.clip_note||''));
      if(canEdit()){
        const tags=editable(input('text',(c.tags||[]).join(', '),{maxlength:820}),true);
        const memo=editable(node('textarea',null,{maxlength:4000}),true);memo.value=c.clip_note||'';
        card.append(control('Tags (Komma getrennt)',tags),control('Clip-Notiz',memo),writeButton('Clip-Metadaten speichern',()=>command('/clips/'+c.clip_id+'/annotations','PATCH',{revision:c.revision,tags:tags.value.split(',').map(x=>x.trim()).filter(Boolean),clip_note:memo.value}),false));
      }
    }
    buttons.append(writeButton('Zum Projekt',()=>addClips([c]),!canProject()||!st.context||!active));
    card.append(buttons);$('clips').append(card);
  }
  $('more-clips').hidden=!st.clipCursor;$('more-clips').disabled=st.busy||!!st.pending||st.stale;
  renderBulk();
}
function renderBulk(){
  clear('bulk');const rows=st.clips.filter(c=>st.selected.has(c.clip_id)&&c.rights==='active');
  $('bulk').append(node('p',rows.length+' ausgewählt'));
  for(const [a,l] of [['save','Auswahl aufheben'],['reject','Auswahl aussortieren'],['restore','Auswahl zurücksetzen']]){
    $('bulk').append(writeButton(l,()=>command('/clips/bulk','POST',{action:a,clips:rows.map(c=>({clip_id:c.clip_id,revision:c.revision}))}),!canEdit()||!rows.length));
  }
  $('bulk').append(writeButton('Auswahl zum Projekt',()=>addClips(rows),!canProject()||!st.context||!rows.length));
}
async function addClips(rows){
  for(const c of rows){
    const p=st.context?.project;if(!p||!canProject()||c.rights!=='active')break;
    if(p.items.some(i=>i.clip_id===c.clip_id)){status('Clip bereits im Projekt; nicht erneut hinzugefügt.');continue;}
    if((c.project_uses||c.public_uses)&&!window.confirm('Dieser Clip wird bereits verwendet. Trotzdem hinzufügen?'))continue;
    if(!await command('/projects/'+p.project_id+'/items','POST',{clip_id:c.clip_id,revision:p.revision}))break;
  }
}
function renderProjects(){
  clear('projects');clear('create');
  for(const p of st.projects){if(!uuid(p.project_id))continue;const b=button(p.title+' · '+p.state,()=>openProject(p.project_id),st.busy||!!st.pending);b.setAttribute('aria-pressed',String(p.project_id===st.current));$('projects').append(b);}
  $('more-projects').hidden=!st.projectCursor;$('more-projects').disabled=st.busy||!!st.pending||st.stale;
  const f=node('form');const t=editable(input('text','',{required:'',maxlength:200,placeholder:'Highlights #001'}),canEdit());
  f.append(control('Neues Projekt',t),writeButton('Erstellen',()=>{},!canEdit()));f.lastChild.type='submit';
  f.addEventListener('submit',e=>{e.preventDefault();if(t.value.trim())command('/projects','POST',{title:t.value},r=>{if(uuid(r?.project_id))st.current=r.project_id;});});$('create').append(f);
}
async function openProject(id){if(!uuid(id)||st.pending||st.busy)return;if((st.dirty||st.itemDrafts.size)&&!window.confirm('Lokalen Entwurf verwerfen?'))return;st.itemDrafts.clear();st.current=id;st.dirty=false;st.stale=false;st.context=null;clear('project');await refresh(true);}
function renderProject(){
  clear('project');const x=st.context;if(!x)return;
  const p=x.project,items=ordered(p),clips=new Map(x.clips.map(c=>[c.clip_id,c]));
  const panel=$('project');panel.append(node('h3',p.title),node('p','Revision '+p.revision+' · '+p.state));
  const allow=canProject(), title=editable(input('text',p.title,{maxlength:200,required:''}),allow);
  const states=['draft','preparing','editing','review','ready'];if(!states.includes(p.state))states.unshift(p.state);
  const state=editable(select(states,p.state),allow);
  const f=node('form');f.append(control('Projekttitel',title),control('Status',state),writeButton('Projekt speichern',()=>{},!allow));f.lastChild.type='submit';
  f.addEventListener('submit',e=>{e.preventDefault();const body={revision:p.revision};if(title.value!==p.title)body.title=title.value;if(state.value!==p.state)body.state=state.value;if(Object.keys(body).length===1){status('Keine Projektänderung.');return;}command('/projects/'+p.project_id,'PATCH',body);});panel.append(f);
  const responsible=editable(input('text',p.responsible_id||'',{maxlength:20,pattern:'[1-9][0-9]{0,19}'}),allow);panel.append(control('Verantwortliche Discord-ID (optional)',responsible),writeButton('Verantwortlichkeit speichern',()=>command('/projects/'+p.project_id+'/responsible','POST',{revision:p.revision,responsible_id:responsible.value.trim()||null}),!allow));
  const ol=node('ol');
  for(let n=0;n<items.length;n++){
    const i=items[n],c=clips.get(i.clip_id),li=node('li');li.append(node('h3',clipLabel(c)),node('p',c?c.rights+' · '+c.asset:'Clip nicht verfügbar',{class:usable(c)?'muted':'warning'}));
    const draft=st.itemDrafts.get(i.item_id),conflict=!!draft&&draft.revision!==i.revision;
    const note=keyed(node('textarea',null,{maxlength:4000,'aria-label':'Schnittnotiz für Position '+i.position}),i.item_id+'note');note.value=draft?.note??i.note??'';
    note.dataset.write='1';note.readOnly=conflict;note.disabled=!allow;
    const [lab,inc]=check('Im Video enthalten',draft?.included??i.included);inc.dataset.write='1';inc.disabled=!allow||conflict||(!i.included&&c?.rights!=='active');
    const saveDraft=()=>{if(!conflict)st.itemDrafts.set(i.item_id,{revision:draft?.revision??i.revision,note:note.value,included:inc.checked});};
    note.addEventListener('input',saveDraft);inc.addEventListener('change',saveDraft);
    if(conflict){li.append(node('p','Diese Position wurde inzwischen geändert. Dein Entwurf bleibt sichtbar; nicht automatisch überschreiben.',{class:'warning'}),button('Entwurf dieser Position verwerfen',()=>{st.itemDrafts.delete(i.item_id);render();}));}
    li.append(lab,control('Schnittnotiz',note),group(
      keyed(writeButton('Nach oben',()=>command('/projects/'+p.project_id+'/items/reorder','POST',reorder(p,i.item_id,-1)),!allow||n===0),i.item_id+'up'),
      keyed(writeButton('Nach unten',()=>command('/projects/'+p.project_id+'/items/reorder','POST',reorder(p,i.item_id,1)),!allow||n===items.length-1),i.item_id+'down'),
      writeButton('Notiz / Auswahl speichern',()=>command('/project-items/'+i.item_id,'PATCH',{note:note.value,included:inc.checked,revision:draft?.revision??i.revision},()=>st.itemDrafts.delete(i.item_id)),!allow||conflict),
      writeButton('Entfernen',()=>{if(window.confirm('Clip aus diesem Projekt entfernen?'))command('/project-items/'+i.item_id,'DELETE',{revision:i.revision},()=>st.itemDrafts.delete(i.item_id));},!allow)));
    ol.append(li);
  }
  panel.append(ol);
  for(const [id,draft] of st.itemDrafts)if(!items.some(i=>i.item_id===id)){const lost=node('article');lost.append(node('p','Position wurde entfernt. Nicht gespeicherte lokale Notiz:',{class:'warning'}),node('pre',draft.note),button('Entwurf verwerfen',()=>{st.itemDrafts.delete(id);render();}));panel.append(lost);}
  const allReady=items.some(i=>i.included)&&items.filter(i=>i.included).every(i=>usable(clips.get(i.clip_id)));
  panel.append(node('h3','Export'),node('p','Schnitt extern; der Export enthält die eingefrorene Reihenfolge. Rechte werden beim Download erneut geprüft.'));
  panel.append(writeButton('Export vorbereiten',()=>command('/projects/'+p.project_id+'/exports','POST',{revision:p.revision}),!canMedia()||!allReady));
  for(const ex of x.exports){
    const a=node('p','Export '+ex.revision+' · '+(ex.blocked?'gesperrt':new Date(ex.expires_at).toLocaleString('de-DE')));
    if(st.boot.media_ready&&st.boot.capabilities.download&&!st.stale&&!st.pending&&!st.recoveredKey&&!ex.blocked&&Date.parse(ex.expires_at)>Date.now()&&uuid(ex.export_id)){a.append(' ',node('a','Download prüfen',{href:api.base+'/exports/'+ex.export_id+'/download',rel:'noreferrer','data-media':'1'}));}panel.append(a);
  }
  if(!st.boot.media_ready)panel.append(node('p','Medienanschluss noch nicht freigegeben. Vorschau, Downloads und Uploads sind gesperrt.',{class:'warning'}));
  renderFinal(panel,p,clips,x,allReady);
  for(const pub of x.publications)renderPublication(panel,pub);
}
function renderFinal(panel,p,clips,x,allReady){
  panel.append(node('h3','Finales Video und Veröffentlichung'));
  const allow=canMedia()&&st.boot.capabilities.publish===true&&p.state==='ready'&&allReady;
  if(!allow)panel.append(node('p','Für die Veröffentlichung sind ein freigegebenes Projekt, aktive Rechte, native Medien und eine verifizierte Datei mit unveränderter Inhalts- und Rechtebindung erforderlich.'));
  for(const [kind,label,accept] of [['final_video','Finales MP4','video/mp4'],['thumbnail','Thumbnail','image/*']]){
    const file=input('file','',{accept});file.dataset.write='1';file.disabled=!allow;
    file.addEventListener('change',markDirty);
    const b=writeButton('Datei laden / fortsetzen',()=>{const previous=st.mediaSessions.get(kind);const selected=file.files[0]||previous?.file;if(selected)upload(p,kind,selected);},!allow);
    panel.append(group(control(label,file),b));
  }
  const f=node('form');f.classList.add('final');
  const ups=x.uploads.filter(u=>u.project_revision===p.revision&&uuid(u.upload_id));
  const opt=(kind)=>[{value:'',label:'Bitte wählen'},...ups.filter(u=>u.kind===kind).map(u=>({value:u.upload_id,label:u.upload_id+' · '+u.size_bytes+' Bytes'}))];
  const video=editable(select(opt('final_video')),allow),thumb=editable(select(opt('thumbnail')),allow);
  if(opt('final_video').length===2)video.value=opt('final_video')[1].value;
  const title=editable(input('text',p.title,{maxlength:100,required:''}),allow),intro=editable(node('textarea',null,{maxlength:2000}),allow);
  const target=editable(select([{value:'',label:'Zielkanal wählen'},...st.boot.target_channels]),allow);
  const visibility=editable(select(['private','unlisted','public'],'private'),allow),schedule=editable(input('datetime-local'),allow);
  const [confirmedLabel,confirmed]=check('Enthaltene Clips und Reihenfolge bestätigt');editable(confirmed,allow);
  const [creditsLabel,credits]=check('Credits im Video geprüft');editable(credits,allow);
  const [pitchLabel,pitch]=check('Community-Pitch im Video geprüft');editable(pitch,allow);
  const [reviewLabel,review]=check('Musik, Rechte, Qualität und Inhalt geprüft');editable(review,allow);
  const preview=node('pre',description(p,clips,st.boot));
  intro.addEventListener('input',()=>{preview.textContent=description(p,clips,st.boot,intro.value);});
  f.append(control('Verifiziertes Video',video),control('Verifiziertes Thumbnail (optional)',thumb),control('Videotitel',title),control('Einleitung (optional)',intro),control('Zielkanal (Allowlist)',target),control('Gewünschte Sichtbarkeit',visibility),control('Zeitpunkt (nur public, lokale Zeit)',schedule),node('p','Beschreibungsvorschau (Server erzeugt die endgültige Beschreibung):'),preview,
    node('p','Reihenfolge: '+ordered(p).filter(i=>i.included).map(i=>clipLabel(clips.get(i.clip_id))).join(' → ')),confirmedLabel,creditsLabel,pitchLabel,reviewLabel,writeButton('Veröffentlichung beauftragen',()=>{},!allow));
  f.lastChild.type='submit';f.addEventListener('submit',e=>{e.preventDefault();if(!allow)return;try{
    const body=publishBody(p,clips,{upload_id:video.value,thumbnail_upload_id:thumb.value,title:title.value,intro:intro.value,target_channel_ref:target.value,visibility:visibility.value,scheduled_at:schedule.value?new Date(schedule.value).toISOString():null,confirmed:confirmed.checked,checklist:{credits:credits.checked,pitch:pitch.checked,content_review:review.checked}},st.boot,ups);
    if(window.confirm('Veröffentlichungsauftrag verbindlich anlegen?'))command('/projects/'+p.project_id+'/publish','POST',body);
  }catch(err){status(err.message);}});panel.append(f);
}
async function upload(p,kind,file){
  if(!canMedia()||st.busy||p.revision!==st.context?.project.revision)return;
  st.busy=true;setBusy(true);
  const epoch=st.epoch,path='/projects/'+p.project_id+'/uploads';
  try{
    // Session and key retained for the same File in this page after interruption.
    let entry=st.mediaSessions.get(kind);
    if(!entry||entry.file!==file||entry.project!==p.project_id||(!entry.session&&entry.revision!==p.revision)){entry={file,project:p.project_id,revision:p.revision,key:api.key(),session:null,chunkKeys:new Map(),completeKey:api.key()};st.mediaSessions.set(kind,entry);}
    if(!entry.session)entry.session=await api.mutate(path,'POST',{kind,revision:p.revision,filename:file.name,size_bytes:String(file.size)},entry.key);
    const u=entry.session.upload_id;if(!uuid(u))throw new Error('upload id');
    const base=path+'/'+u;
    const port={
      offset:async()=>{const r=await api.request(base,{method:'HEAD'});const o=r.headers.get('Upload-Offset');if(o===null||!/^\d+$/.test(o))throw new Error('offset');return Number(o);},
      chunk:async(_u,off,blob)=>{if(!entry.chunkKeys.has(off))entry.chunkKeys.set(off,api.key());const r=await api.request(base,{method:'PATCH',body:blob,raw:true,headers:{'Content-Type':'application/offset+octet-stream','Upload-Offset':String(off)},key:entry.chunkKeys.get(off)});return r.offset;},
      complete:async()=>api.mutate(base+'/complete','POST',{},entry.completeKey)
    };
    await transfer(file,entry.session,port,(off,size)=>status('Upload: '+Math.floor(off/size*100)+' % · noch nicht veröffentlicht'));
    if(epoch!==st.epoch)return;st.mediaSessions.delete(kind);st.dirty=false;status('Upload abgeschlossen; zentrale Verifikation wird neu abgefragt.');
  }catch(e){if(epoch===st.epoch){report(e);if(st.boot)status('Upload nicht bestätigt. Mit derselben Datei und Session fortsetzen.');}}
  finally{st.busy=false;setBusy(false);}
  if(epoch===st.epoch&&!st.mediaSessions.has(kind))await refresh(true);
}
function renderPublication(panel,pub){
  const section=node('article');section.append(node('h3','Publikation '+pub.publication_id),node('p','Bestätigter Serverstatus: '+pub.state));
  if(pub.state==='public'&&pub.privacy==='public'&&typeof pub.public_url==='string'&&/^https:\/\/www\.youtube\.com\/watch\?v=[A-Za-z0-9_-]{11}$/.test(pub.public_url)){
    section.append(node('a','Öffentliches Video',{href:pub.public_url,rel:'noreferrer noopener',target:'_blank'}));
    const canVote=canEdit()&&st.boot.capabilities.vote===true, f=node('form'), ids=[{value:'',label:'—'},...(pub.candidates||[]).map(i=>({value:i.clip_id,label:'Clip '+i.position+' · '+i.clip_id}))];
    const ranks=[1,2,3].map(n=>{const s=editable(select(ids,pub.vote?.places?.find(v=>v.position===n)?.clip_id||''),canVote);f.append(control('Platz '+n,s));return s;});
    const note=editable(node('textarea'),canVote);note.value=pub.vote?.note||'';
    f.append(control('Redaktionelle Auswertungsnotiz',note),writeButton('Voting-Ergebnis speichern',()=>{},!canVote));f.lastChild.type='submit';
    f.addEventListener('submit',e=>{e.preventDefault();const places=ranks.map((s,i)=>({position:i+1,clip_id:s.value})).filter(p=>p.clip_id);if(!places.length||new Set(places.map(p=>p.clip_id)).size!==places.length){status('Unterschiedliche enthaltene Clips auswählen.');return;}command('/publications/'+pub.publication_id+'/vote-results','POST',{revision:pub.vote?.revision??0,places,note:note.value});});section.append(f);
  }else if(pub.state==='uncertain')section.append(node('p','Ungewisser externer Effekt: keine erneute Veröffentlichung. Owner-Reconciliation erforderlich.',{class:'warning'}));
  panel.append(section);
  const epoch=st.epoch;
  mountPublicationControl(section,pub.publication_id,api.csrf,st.boot.capabilities,()=>st.epoch===epoch&&st.boot?.capabilities?.read===true&&!st.stale&&!st.busy&&!st.pending&&!st.recoveredKey,()=>refresh(true));
}
$('filters').addEventListener('submit',e=>{e.preventDefault();if(st.pending||st.busy)return;if((st.dirty||st.itemDrafts.size)&&!window.confirm('Lokalen Entwurf verwerfen?'))return;st.itemDrafts.clear();const f=new FormData(e.target);st.filters={};for(const k of ['creator','editorial','rights','provider','tag'])if(f.get(k))st.filters[k]=f.get(k);if(f.get('date'))st.filters.date=f.get('date')+'T00:00:00Z';st.filters.search=String(f.get('search')||'');st.clipPages=1;st.selected.clear();st.dirty=false;refresh(true);});
async function more(which){if(st.busy||st.pending||st.stale)return;const epoch=st.epoch,req=++st.readEpoch;try{const clips=which==='clips',cursor=clips?st.clipCursor:st.projectCursor;if(!cursor)return;const p=listPage(await api.list('/'+which,clips?st.filters:{},cursor));if(p.items.some(r=>r.guild_id!==api.guild))throw new ApiError(403);if(epoch!==st.epoch||req!==st.readEpoch)return;if(clips){st.clips=mergePage(st.clips,p.items,'clip_id');st.clipCursor=p.next_cursor;st.clipPages++;renderClips();}else{st.projects=mergePage(st.projects,p.items,'project_id');st.projectCursor=p.next_cursor;st.projectPages++;renderProjects();}}catch(e){report(e);}}
$('more-clips').addEventListener('click',()=>more('clips'));$('more-projects').addEventListener('click',()=>more('projects'));
// SSE carries only invalidations. Every reconnect and every fresh read crosses
// the host ACL; event payloads never become state or authorize a write.
function queueLiveRefresh(){
  if(!liveActive||document.hidden||!livePending||signalTimer)return;
  signalTimer=setTimeout(async()=>{
    signalTimer=null;
    if(!liveActive||document.hidden||!livePending)return;
    if(st.busy||refreshing){queueLiveRefresh();return;}
    livePending=false;
    await refresh();
  },150+Math.random()*350);
}
function requestLiveRefresh(){livePending=true;queueLiveRefresh();}
function startLive(){
  if(liveActive||document.hidden)return;
  liveActive=true;lastSignal=Date.now();
  const connect=()=>{
    if(!liveActive||document.hidden||events||typeof EventSource!=='function')return;
    const source=new EventSource(api.base+'/dashboard/events');
    events=source;
    source.addEventListener('refresh',()=>{
      if(events!==source||!liveActive)return;
      lastSignal=Date.now();requestLiveRefresh();
    });
    source.onerror=()=>{
      if(events!==source||!liveActive)return;
      // Normal bounded SSE EOF reconnects automatically. A rejected or
      // unavailable endpoint instead triggers a fresh fail-closed API check.
      if(source.readyState===EventSource.CLOSED){
        source.close();events=null;requestLiveRefresh();
      }else if(Date.now()-lastSignal>30000){requestLiveRefresh();}
    };
  };
  connect();
  const watchdog=()=>{
    if(!liveActive||document.hidden)return;
    if(!events||Date.now()-lastSignal>30000){requestLiveRefresh();connect();}
    timer=setTimeout(watchdog,20000+Math.random()*10000);
  };
  timer=setTimeout(watchdog,20000+Math.random()*10000);
}
function stopLive(){
  liveActive=false;livePending=false;events?.close();events=null;
  clearTimeout(timer);clearTimeout(signalTimer);timer=null;signalTimer=null;
}
try{
  api=new Client(guildFromPath(location.pathname));st.recoveredKey=remembered();
  await refresh(true);
  startLive();
  document.addEventListener('visibilitychange',()=>{if(document.hidden)stopLive();else{startLive();requestLiveRefresh();}});
  addEventListener('pagehide',stopLive);
  addEventListener('pageshow',e=>{if(e.persisted){startLive();requestLiveRefresh();}});
}catch(e){status('Community Clip Studio nicht verfügbar.');$('mode').textContent='Kein Zugriff';}
