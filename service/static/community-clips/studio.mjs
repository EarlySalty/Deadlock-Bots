import {mountPublicationControl} from './delta_web_control.mjs';
import {Client,ApiError,guildFromPath,uuid,revision,mayEdit,usable,ordered,reorder,publishBody,description,transfer,EDITORIAL,RIGHTS,PROJECT_STATE,PUBLICATION_STATE,ASSET,VISIBILITY,duration,day,when,bytes,targetLabel,studioTabs} from './api.mjs';

const $=id=>document.getElementById(id);
const node=(tag,text,attrs={})=>{const e=document.createElement(tag);if(text!==undefined&&text!==null)e.textContent=String(text);for(const [k,v] of Object.entries(attrs)){if(v!==undefined&&v!==null)e.setAttribute(k,String(v));}return e;};
const button=(label,fn,disabled=false)=>{const b=node('button',label,{type:'button',class:'b'});b.disabled=disabled;b.addEventListener('click',fn);return b;};
const control=(label,e)=>{const l=node('label',label);if(!e.hasAttribute('aria-label'))e.setAttribute('aria-label',label);l.append(e);return l;};
const check=(label,checked=false)=>{const e=node('input',null,{type:'checkbox'});e.checked=checked;const l=control(label,e);l.classList.add('check');return [l,e];};
const input=(type,value='',attrs={})=>{const e=node('input',null,{type,...attrs});e.value=value;return e;};
const select=(values,current='')=>{const e=node('select');for(const v of values){const o=node('option',v.label??v,{value:v.value??v});e.append(o);}e.value=current;return e;};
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
function lockOut(){st.epoch++;st.boot=null;api.csrf=null;st.context=null;st.clips=[];st.projects=[];st.selected.clear();st.mediaSessions.clear();st.itemDrafts.clear();st.pending=null;st.recoveredKey=remembered();st.dirty=false;st.stale=false;st.current=null;st.clipPages=1;st.projectPages=1;creators.clear();clear('clips');clear('projects');clear('project');clear('retry');clear('operations');$('content').hidden=true;$('mode').textContent='Kein Zugriff';}
function report(e){status(problem(e));if(e instanceof ApiError&&[401,403].includes(e.status)){lockOut();}}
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
function creditText(c){return c?.credit?.opt_out===true?'Keine Namensnennung gewünscht':c?.credit?.name;}
function clipLabel(c){return c?.rights==='active'?(c.source?.title||c.credit?.name||'Clip'):'Clip ohne Freigabe';}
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
    const who=api.request('/creators').catch(()=>null);
    const early=Promise.all([readPages('/projects',{},st.projectPages),st.current?api.request('/dashboard/projects/'+st.current):null]);
    early.catch(()=>{});
    const boot=await api.request('/dashboard');
    if(epoch!==st.epoch||req!==st.readEpoch)return;
    if(boot.guild_id!==api.guild||boot.enabled!==true||boot.capabilities?.read!==true||typeof boot.csrf_token!=='string'||!boot.csrf_token||!Array.isArray(boot.target_channels))throw new ApiError(403);
    api.csrf=boot.csrf_token;
    if(st.pending&&boot.capabilities.edit!==true){lockOut();status('Berechtigung geändert; ungewisse Anfrage kann nur nach erneuter Prüfung bestätigt werden.');return;}
    const [p,x]=await early,listed=await who;
    if(epoch!==st.epoch||req!==st.readEpoch)return;
    const known=listed?creatorList(listed):new Map(creators);
    const c=await readPages('/clips',st.filters,st.clipPages);
    if(epoch!==st.epoch||req!==st.readEpoch)return;
    const creatorsChanged=JSON.stringify([...creators])!==JSON.stringify([...known]);
    creators.clear();for(const [id,name] of known)creators.set(id,name);
    const cp=listPage(c),pp=listPage(p),ctx=x?checkContext(x):null;
    if([...cp.items,...pp.items].some(r=>r.guild_id!==api.guild))throw new ApiError(403);
    if(st.recoveredKey){const r=await api.request('/dashboard/receipts/'+st.recoveredKey);if(epoch!==st.epoch||req!==st.readEpoch)return;if(r.committed===true){remember(null);st.recoveredKey=null;status('Vorherige Änderung durch Serverbeleg bestätigt.');}else status('Vorherige Anfrage ungewiss. Serverstand prüfen; keine automatische Wiederholung.');}
    const authChanged=st.boot&&(JSON.stringify(st.boot.capabilities)!==JSON.stringify(boot.capabilities)||st.boot.media_ready!==boot.media_ready);
    const rightsChanged=st.boot&&[...st.clips,...(st.context?.clips||[])].some(old=>old.rights==='active'&&[...cp.items,...(ctx?.clips||[])].every(fresh=>fresh.clip_id!==old.clip_id||fresh.rights!=='active'));
    const changed=creatorsChanged||JSON.stringify([st.boot,st.clips,st.projects,st.context])!==JSON.stringify([boot,cp.items,pp.items,ctx]);
    st.boot=boot;
    if(!force&&!authChanged&&!rightsChanged&&st.dirty&&changed){st.stale=true;$('content').hidden=false;$('mode').textContent=boot.capabilities.edit?'':'Nur Lesezugriff';status('Neue Änderungen verfügbar. Entwurf bleibt sichtbar; vor dem Speichern neu laden.');disableWrites();return;}
    if(!force&&!authChanged&&!changed&&!st.stale)return;
    st.stale=false;st.dirty=false;
    st.clips=cp.items;st.clipCursor=cp.next_cursor;st.projects=pp.items;st.projectCursor=pp.next_cursor;st.context=ctx;
    st.selected=new Set([...st.selected].filter(id=>st.clips.some(c=>c.clip_id===id)));
    if(authChanged||rightsChanged){st.mediaSessions.clear();st.itemDrafts.clear();st.selected.clear();if(rightsChanged)status('Rechte oder Sichtbarkeit geändert. Medien und lokale Entwürfe wurden aus Sicherheitsgründen zurückgesetzt.');}
    if(ctx)for(const [k,s] of st.mediaSessions)if(s.project!==ctx.project.project_id)st.mediaSessions.delete(k);
    render();
  }catch(e){if(epoch!==st.epoch||req!==st.readEpoch)return;report(e);if(!st.boot){$('content').hidden=true;if(e.status!==401&&e.status!==403){clear('retry');$('retry').append(button('Erneut laden',()=>refresh(true)));}}else{st.stale=true;disableWrites();$('content').hidden=true;clear('operations');$('mode').textContent='Zugriff vorübergehend nicht verifiziert';}}
}
function disableWrites(){for(const e of $('content').querySelectorAll('[data-write],[data-media]'))e.disabled=true;for(const v of $('content').querySelectorAll('video')){v.removeAttribute('src');v.load();v.remove();}for(const a of $('content').querySelectorAll('a[data-media]'))a.removeAttribute('href');clear('retry');$('retry').append(button('Neu laden und Entwurf verwerfen',()=>refresh(true)));}
function writeButton(label,fn,disabled){const b=button(label,fn,disabled);b.dataset.write='1';return b;}
const creators=new Map(),opened=new Set();
const chip=(text,tone)=>node('span',text,{class:'chip','data-tone':tone});
const box=(tag,cls)=>node(tag,null,{class:cls});
function empty(title,text,action){const e=box('div','empty');e.append(node('strong',title));if(text)e.append(node('p',text));if(action)e.append(action);return e;}
function fold(label,key){const d=node('details');d.open=opened.has(key);d.addEventListener('toggle',()=>{if(d.open)opened.add(key);else opened.delete(key);});d.append(node('summary',label));return d;}
function block(title,aside){const s=box('section','block'),h=node('h3',title);if(aside)h.append(node('span',aside,{class:'hint'}));s.append(h);return s;}
function filtered(){return Object.entries(st.filters).some(([k,v])=>k!=='search'||!!v);}
function render(){
  if(!st.boot)return;
  const key=focusKey();$('content').hidden=false;
  $('mode').textContent=st.boot.capabilities.edit?'':'Nur Lesezugriff';
  $('operations').replaceChildren(...studioTabs(st.boot.capabilities,api.guild,'studio',st.boot.enabled));
  renderClips();renderProjects();renderProject();renderRetry();restoreFocus(key);
}
function creatorList(v){const m=new Map();for(const r of Array.isArray(v?.items)?v.items:[])if(typeof r.creator_id==='string'&&r.creator_id&&typeof r.name==='string'&&r.name.trim())m.set(r.creator_id,r.name);return m;}
function syncCreators(){
  const s=$('filters').elements.creator,current=st.filters.creator||'';
  s.replaceChildren(node('option','Alle',{value:''}),...[...creators].sort((a,b)=>a[1].localeCompare(b[1],'de')).map(([id,name])=>node('option',name,{value:id})));
  if(current&&!creators.has(current))s.append(node('option','Gewählter Streamer',{value:current}));
  s.value=current;
}
function renderClips(){
  clear('clips');syncCreators();
  if(!st.clips.length)$('clips').append(filtered()?empty('Keine Treffer','Andere Filter oder Suchbegriffe probieren.',button('Filter zurücksetzen',()=>{$('filters').reset();$('filters').requestSubmit();})):empty('Noch keine Clips','Neue Einreichungen erscheinen hier automatisch.'));
  for(const c of st.clips){if(uuid(c.clip_id)&&revision(c.revision))$('clips').append(clipRow(c));}
  $('more-clips').hidden=!st.clipCursor;$('more-clips').disabled=st.busy||!!st.pending||st.stale;
  renderBulk();
}
function clipChips(c){
  const chips=box('div','chips'),active=c.rights==='active';
  chips.append(chip(EDITORIAL[c.editorial]||'Unbekannt',{saved:'ok',selected:'gold',used:'gold'}[c.editorial]));
  if(!active){const [t,tone]=RIGHTS[c.rights]||['Rechte unklar','bad'];chips.append(chip(t,tone));}
  else if(c.asset!=='ready'){const [t,tone]=ASSET[c.asset]||['Medien unklar','bad'];chips.append(chip(t,tone));}
  if(active&&c.project_uses)chips.append(chip(c.project_uses===1?'In 1 Projekt':'In '+c.project_uses+' Projekten','warn'));
  if(active&&c.public_uses)chips.append(chip(c.public_uses+'× veröffentlicht','warn'));
  if(active)for(const t of c.tags||[])chips.append(chip('#'+t));
  return chips;
}
function clipRow(c){
  const active=c.rights==='active',edit=st.boot.capabilities.edit===true,row=node('article',null,{class:'clip','data-selected':String(st.selected.has(c.clip_id))});
  const pick=box('div','pick'),cb=node('input',null,{type:'checkbox','aria-label':'Auswählen: '+clipLabel(c)});cb.checked=st.selected.has(c.clip_id);cb.dataset.write='1';cb.disabled=!canEdit()||!active;
  cb.addEventListener('change',()=>{if(cb.checked)st.selected.add(c.clip_id);else st.selected.delete(c.clip_id);row.dataset.selected=String(cb.checked);renderBulk();});pick.append(cb);
  const playable=active&&c.asset==='ready'&&st.boot.media_ready&&st.boot.capabilities.download&&!st.pending&&!st.recoveredKey;
  const frame=keyed(node('button',null,{type:'button',class:'frame','aria-label':playable?'Vorschau abspielen: '+clipLabel(c):'Keine Vorschau verfügbar'}),c.clip_id+'preview');frame.disabled=!playable||st.stale;if(playable)frame.dataset.media='1';
  const d=active?duration(c.source?.duration_ms):'';if(d)frame.append(node('span',d,{class:'dur'}));
  const media=box('div','clip-media');media.hidden=true;
  frame.addEventListener('click',()=>{if(media.firstChild){media.replaceChildren();media.hidden=true;return;}const v=node('video',null,{controls:'',autoplay:'',preload:'none','aria-label':'Clip-Vorschau'});v.src=api.base+'/clips/'+c.clip_id+'/preview';v.addEventListener('error',()=>status('Vorschau nicht verfügbar oder Rechte geändert.'));media.append(v);media.hidden=false;});
  const body=box('div','clip-body');body.append(node('p',clipLabel(c),{class:'clip-title',title:clipLabel(c)}));
  if(active){const s=c.source||{};body.append(node('p',[creditText(c),day(s.created_at),s.width&&s.height?s.width+'×'+s.height:null].filter(Boolean).join(' · '),{class:'clip-meta'}));}
  body.append(clipChips(c));if(active&&c.clip_note)body.append(node('p',c.clip_note,{class:'note'}));
  row.append(pick,frame,body);
  if(edit&&active){
    const acts=box('div','row-actions clip-actions'),current={inbox:'restore',saved:'save',rejected:'reject'}[c.editorial];
    for(const [action,label] of [['save','Merken'],['reject','Aussortieren'],['restore','Zurück in Eingang']])if(action!==current)acts.append(keyed(writeButton(label,()=>command('/clips/'+c.clip_id+'/actions','POST',{action,revision:c.revision}),!canEdit()),c.clip_id+action));
    if(st.context)acts.append(keyed(writeButton('Ins Projekt',()=>addClips([c]),!canProject()),c.clip_id+'add'));
    row.append(acts);
    const more=fold('Tags und Notiz',c.clip_id+'more');more.classList.add('clip-extra');
    const tags=editable(input('text',(c.tags||[]).join(', '),{maxlength:820,placeholder:'teamfight, ult'}),canEdit()),memo=editable(node('textarea',null,{maxlength:4000}),canEdit());memo.value=c.clip_note||'';
    const inner=box('div','edit-box'),save=box('div','row-actions');
    save.append(writeButton('Speichern',()=>command('/clips/'+c.clip_id+'/annotations','PATCH',{revision:c.revision,tags:tags.value.split(',').map(x=>x.trim()).filter(Boolean),clip_note:memo.value}),!canEdit()));
    if(st.boot.capabilities.incident===true){const b=writeButton('Rechte sperren',()=>{if(window.confirm('Clip sperren? Unveröffentlichte Verwendungen werden blockiert.'))command('/clips/'+c.clip_id+'/actions','POST',{action:'block',revision:c.revision});},!canEdit());b.classList.add('b-bad');save.append(b);}
    inner.append(control('Tags, mit Komma getrennt',tags),control('Notiz',memo),save);more.append(inner);row.append(more);
  }
  row.append(media);
  return row;
}
function renderBulk(){
  clear('bulk');const bar=$('bulk'),rows=st.clips.filter(c=>st.selected.has(c.clip_id)&&c.rights==='active');
  bar.hidden=!rows.length;if(!rows.length)return;
  bar.append(node('strong',rows.length+' ausgewählt'));
  for(const [a,l] of [['save','Merken'],['reject','Aussortieren'],['restore','Zurück in Eingang']])bar.append(writeButton(l,()=>command('/clips/bulk','POST',{action:a,clips:rows.map(c=>({clip_id:c.clip_id,revision:c.revision}))}),!canEdit()));
  if(st.context)bar.append(writeButton('Ins Projekt',()=>addClips(rows),!canProject()));
  const none=button('Auswahl leeren',()=>{st.selected.clear();renderClips();});none.classList.add('b-ghost');bar.append(none);
}
async function addClips(rows){
  for(const c of rows){
    const p=st.context?.project;if(!p||!canProject()||c.rights!=='active')break;
    if(p.items.some(i=>i.clip_id===c.clip_id)){status('Clip ist schon im Projekt.');continue;}
    if((c.project_uses||c.public_uses)&&!window.confirm('Dieser Clip wird bereits verwendet. Trotzdem hinzufügen?'))continue;
    if(!await command('/projects/'+p.project_id+'/items','POST',{clip_id:c.clip_id,revision:p.revision}))break;
  }
}
function renderProjects(){
  clear('projects');clear('create');
  if(!st.projects.length)$('projects').append(empty('Noch kein Projekt',st.boot.capabilities.edit?'Projekt anlegen und Clips mit „Ins Projekt“ sammeln.':null));
  for(const p of st.projects){if(!uuid(p.project_id))continue;const b=node('button',null,{type:'button',class:'proj'});b.append(node('span',p.title),chip(PROJECT_STATE[p.state]||p.state,p.state==='ready'?'ok':p.state==='published'?'gold':undefined));b.disabled=st.busy||!!st.pending;b.setAttribute('aria-pressed',String(p.project_id===st.current));b.addEventListener('click',()=>openProject(p.project_id));$('projects').append(b);}
  $('more-projects').hidden=!st.projectCursor;$('more-projects').disabled=st.busy||!!st.pending||st.stale;
  if(!st.boot.capabilities.edit)return;
  const f=node('form',null,{class:'create'}),t=editable(input('text','',{required:'',maxlength:200,placeholder:'Neues Projekt','aria-label':'Titel für neues Projekt'}),canEdit());
  const go=writeButton('Anlegen',()=>{},!canEdit());go.type='submit';f.append(t,go);
  f.addEventListener('submit',e=>{e.preventDefault();if(t.value.trim())command('/projects','POST',{title:t.value},r=>{if(uuid(r?.project_id))st.current=r.project_id;});});$('create').append(f);
}
async function openProject(id){if(!uuid(id)||st.pending||st.busy)return;if((st.dirty||st.itemDrafts.size)&&!window.confirm('Lokalen Entwurf verwerfen?'))return;st.itemDrafts.clear();st.current=id;st.dirty=false;st.stale=false;st.context=null;clear('project');await refresh(true);}
function projectSettings(p){
  const allow=canProject(),d=fold('Bearbeiten',p.project_id+'edit'),f=node('form',null,{class:'form'});
  const title=editable(input('text',p.title,{maxlength:200,required:''}),allow);
  const states=['draft','preparing','editing','review','ready'];if(!states.includes(p.state))states.unshift(p.state);
  const state=editable(select(states.map(s=>({value:s,label:PROJECT_STATE[s]||s})),p.state),allow);
  const save=writeButton('Speichern',()=>{},!allow);save.type='submit';
  const row=box('div','form-row');row.append(control('Titel',title),control('Status',state));f.append(row,save);
  f.addEventListener('submit',e=>{e.preventDefault();const body={revision:p.revision};if(title.value!==p.title)body.title=title.value;if(state.value!==p.state)body.state=state.value;if(Object.keys(body).length===1){status('Keine Änderung.');return;}command('/projects/'+p.project_id,'PATCH',body);});
  const responsible=editable(input('text',p.responsible_id||'',{maxlength:20,pattern:'[1-9][0-9]{0,19}',inputmode:'numeric'}),allow);
  const r=box('div','form');r.append(control('Verantwortlich (Discord-Nutzer-ID)',responsible),box('div','row-actions'));r.lastChild.append(writeButton('Verantwortung speichern',()=>command('/projects/'+p.project_id+'/responsible','POST',{revision:p.revision,responsible_id:responsible.value.trim()||null}),!allow));
  d.append(f,r);return d;
}
function itemRow(p,i,n,count,c,allow){
  const li=box('li','item'),draft=st.itemDrafts.get(i.item_id),conflict=!!draft&&draft.revision!==i.revision,body=box('div','item-body'),head=box('div','item-title');
  head.append(node('span',clipLabel(c)));const d=c?.rights==='active'?duration(c.source?.duration_ms):'';if(d)head.append(chip(d));if(!usable(c))head.append(chip(c?c.rights!=='active'?'Rechte fehlen':'Medien fehlen':'Nicht verfügbar','bad'));
  const note=keyed(node('textarea',null,{maxlength:4000,'aria-label':'Schnittnotiz für Position '+(n+1),placeholder:'Schnittnotiz'}),i.item_id+'note');note.value=draft?.note??i.note??'';note.dataset.write='1';note.readOnly=conflict;note.disabled=!allow;
  const [lab,inc]=check('Im Video',draft?.included??i.included);inc.dataset.write='1';inc.disabled=!allow||conflict||(!i.included&&c?.rights!=='active');
  const saveDraft=()=>{if(!conflict)st.itemDrafts.set(i.item_id,{revision:draft?.revision??i.revision,note:note.value,included:inc.checked});};
  note.addEventListener('input',saveDraft);inc.addEventListener('change',saveDraft);
  body.append(head);
  if(conflict)body.append(node('p','Inzwischen geändert. Dein Entwurf bleibt sichtbar.',{class:'warn'}),box('div','row-actions'));
  if(conflict)body.lastChild.append(button('Entwurf verwerfen',()=>{st.itemDrafts.delete(i.item_id);render();}));
  const acts=box('div','row-actions'),remove=writeButton('Entfernen',()=>{if(window.confirm('Clip aus dem Projekt entfernen?'))command('/project-items/'+i.item_id,'DELETE',{revision:i.revision},()=>st.itemDrafts.delete(i.item_id));},!allow);remove.classList.add('b-ghost','b-bad');
  acts.append(lab,
    keyed(writeButton('Hoch',()=>command('/projects/'+p.project_id+'/items/reorder','POST',reorder(p,i.item_id,-1)),!allow||n===0),i.item_id+'up'),
    keyed(writeButton('Runter',()=>command('/projects/'+p.project_id+'/items/reorder','POST',reorder(p,i.item_id,1)),!allow||n===count-1),i.item_id+'down'),
    writeButton('Speichern',()=>command('/project-items/'+i.item_id,'PATCH',{note:note.value,included:inc.checked,revision:draft?.revision??i.revision},()=>st.itemDrafts.delete(i.item_id)),!allow||conflict),remove);
  acts.children[1].setAttribute('aria-label','Position '+(n+1)+' nach oben');acts.children[2].setAttribute('aria-label','Position '+(n+1)+' nach unten');
  body.append(note,acts);li.append(node('span',String(n+1),{class:'pos'}),body);return li;
}
function renderProject(){
  clear('project');const x=st.context;if(!x)return;
  const p=x.project,items=ordered(p),clips=new Map(x.clips.map(c=>[c.clip_id,c])),panel=$('project'),allow=canProject();
  const head=box('div','project-head');head.append(node('h3',p.title),chip(PROJECT_STATE[p.state]||p.state,p.state==='ready'?'ok':p.state==='published'?'gold':undefined));panel.append(head);
  if(st.boot.capabilities.edit===true)panel.append(projectSettings(p));
  const included=items.filter(i=>i.included).length,list=block('Clips im Video',items.length?included+' von '+items.length:null);
  if(!items.length)list.append(node('p',st.boot.capabilities.edit?'Clips mit „Ins Projekt“ hinzufügen.':'Noch keine Clips.',{class:'hint'}));
  const ol=box('ol','items');for(let n=0;n<items.length;n++)ol.append(itemRow(p,items[n],n,items.length,clips.get(items[n].clip_id),allow));if(items.length)list.append(ol);
  for(const [id,draft] of st.itemDrafts)if(!items.some(i=>i.item_id===id)){const lost=box('div','form');lost.append(node('p','Position wurde entfernt. Nicht gespeicherte Notiz:',{class:'warn'}),node('pre',draft.note),box('div','row-actions'));lost.lastChild.append(button('Entwurf verwerfen',()=>{st.itemDrafts.delete(id);render();}));list.append(lost);}
  panel.append(list);
  const allReady=items.some(i=>i.included)&&items.filter(i=>i.included).every(i=>usable(clips.get(i.clip_id)));
  if(!st.boot.media_ready)panel.append(node('p','Medien sind noch nicht freigeschaltet. Vorschau, Export und Upload sind gesperrt.',{class:'warn'}));
  if(st.boot.capabilities.download===true){
    const ex=block('Export');const act=box('div','row-actions');act.append(writeButton('Export erstellen',()=>command('/projects/'+p.project_id+'/exports','POST',{revision:p.revision}),!canMedia()||!allReady));ex.append(act);
    if(items.length&&!allReady)ex.append(node('p','Alle Clips im Video brauchen Rechte und fertige Medien.',{class:'hint'}));
    for(const e of x.exports){
      const line=box('div','line');line.append(node('span',e.blocked?'Export gesperrt':'Gültig bis '+when(e.expires_at)));
      if(st.boot.media_ready&&st.boot.capabilities.download&&!st.stale&&!st.pending&&!st.recoveredKey&&!e.blocked&&Date.parse(e.expires_at)>Date.now()&&uuid(e.export_id)){line.append(node('a','Herunterladen',{href:api.base+'/exports/'+e.export_id+'/download',rel:'noreferrer','data-media':'1',class:'b'}));}
      ex.append(line);
    }
    panel.append(ex);
  }
  renderFinal(panel,p,clips,x,allReady);
  for(const pub of x.publications)renderPublication(panel,pub,clips);
}
function publishGate(p,allReady){
  if(p.state==='blocked')return 'Gesperrt. Dieses Projekt kann gerade nicht veröffentlicht werden.';
  if(p.state==='published')return 'Bereits veröffentlicht.';
  if(p.state==='publishing')return 'Wird gerade veröffentlicht.';
  if(p.state!=='ready')return 'Möglich, sobald das Projekt auf „Fertig“ steht.';
  if(!allReady)return 'Alle Clips im Video brauchen Rechte und fertige Medien.';
  if(!canMedia())return 'Gerade nicht möglich. Medien oder Berechtigung fehlen.';
  return null;
}
function renderFinal(panel,p,clips,x,allReady){
  if(st.boot.capabilities.publish!==true)return;
  const sec=block('Veröffentlichen'),blocked=publishGate(p,allReady);panel.append(sec);
  if(blocked){sec.append(node('p',blocked,{class:'hint'}));return;}
  for(const [kind,label,accept] of [['final_video','Fertiges Video (MP4)','video/mp4'],['thumbnail','Thumbnail','image/*']]){
    const file=input('file','',{accept});file.dataset.write='1';file.addEventListener('change',markDirty);
    const previous=st.mediaSessions.get(kind),b=writeButton(previous?'Fortsetzen':'Hochladen',()=>{const prev=st.mediaSessions.get(kind);const selected=file.files[0]||prev?.file;if(selected)upload(p,kind,selected);});
    const row=box('div','line');row.append(control(label,file),b);sec.append(row);
  }
  const f=node('form',null,{class:'form final'});
  const ups=x.uploads.filter(u=>u.project_revision===p.revision&&uuid(u.upload_id));
  const opt=(kind,name)=>{const list=ups.filter(u=>u.kind===kind);return [{value:'',label:kind==='thumbnail'?'Ohne Thumbnail':'Bitte wählen'},...list.map((u,n)=>({value:u.upload_id,label:name+' '+(n+1)+' · '+bytes(u.size_bytes)}))];};
  const vids=opt('final_video','Video'),video=editable(select(vids),true),thumb=editable(select(opt('thumbnail','Bild')),true);
  if(vids.length===2)video.value=vids[1].value;
  const title=editable(input('text',p.title,{maxlength:100,required:''}),true),intro=editable(node('textarea',null,{maxlength:2000}),true);
  const target=editable(select([{value:'',label:'Kanal wählen'},...st.boot.target_channels.map(t=>({value:t,label:targetLabel(t)}))]),true);
  if(st.boot.target_channels.length===1)target.value=st.boot.target_channels[0];
  const visibility=editable(select(['private','unlisted','public'].map(v=>({value:v,label:VISIBILITY[v]})),'private'),true),schedule=editable(input('datetime-local'),true);
  const [confirmedLabel,confirmed]=check('Clips und Reihenfolge stimmen');editable(confirmed,true);
  const [creditsLabel,credits]=check('Credits im Video geprüft');editable(credits,true);
  const [pitchLabel,pitch]=check('Community-Hinweis im Video geprüft');editable(pitch,true);
  const [reviewLabel,review]=check('Musik, Rechte und Inhalt geprüft');editable(review,true);
  const preview=node('pre',description(p,clips,st.boot));intro.addEventListener('input',()=>{preview.textContent=description(p,clips,st.boot,intro.value);});
  const desc=fold('Beschreibung ansehen',p.project_id+'desc');desc.append(preview);
  const r1=box('div','form-row'),r2=box('div','form-row'),r3=box('div','form-row');
  r1.append(control('Video',video),control('Thumbnail',thumb));r2.append(control('Kanal',target),control('Sichtbarkeit',visibility));r3.append(control('Geplant für (nur öffentlich)',schedule));
  const order=ordered(p).filter(i=>i.included).map((i,n)=>(n+1)+'. '+clipLabel(clips.get(i.clip_id))).join('  ');
  const go=writeButton('Veröffentlichen',()=>{});go.classList.add('b-go');go.type='submit';
  const checks=box('div','form');checks.append(confirmedLabel,creditsLabel,pitchLabel,reviewLabel);
  f.append(r1,control('Titel',title),control('Einleitung (optional)',intro),r2,r3,desc,node('p',order,{class:'hint'}),checks,box('div','row-actions'));f.lastChild.append(go);
  f.addEventListener('submit',e=>{e.preventDefault();try{
    const body=publishBody(p,clips,{upload_id:video.value,thumbnail_upload_id:thumb.value,title:title.value,intro:intro.value,target_channel_ref:target.value,visibility:visibility.value,scheduled_at:schedule.value?new Date(schedule.value).toISOString():null,confirmed:confirmed.checked,checklist:{credits:credits.checked,pitch:pitch.checked,content_review:review.checked}},st.boot,ups);
    if(window.confirm('Veröffentlichung verbindlich beauftragen?'))command('/projects/'+p.project_id+'/publish','POST',body);
  }catch(err){status(err.message);}});sec.append(f);
}
async function upload(p,kind,file){
  if(!canMedia()||st.busy||p.revision!==st.context?.project.revision)return;
  st.busy=true;setBusy(true);
  const epoch=st.epoch,path='/projects/'+p.project_id+'/uploads';
  try{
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
function renderPublication(panel,pub,clips){
  const section=block('Veröffentlichung');section.firstChild.append(chip(PUBLICATION_STATE[pub.state]||'Status unbekannt',pub.state==='public'?'ok':['failed','uncertain'].includes(pub.state)?'bad':undefined));
  if(pub.state==='public'&&pub.privacy==='public'&&typeof pub.public_url==='string'&&/^https:\/\/www\.youtube\.com\/watch\?v=[A-Za-z0-9_-]{11}$/.test(pub.public_url)){
    section.append(node('a','Auf YouTube ansehen',{href:pub.public_url,rel:'noreferrer noopener',target:'_blank'}));
    const canVote=canEdit()&&st.boot.capabilities.vote===true;
    if(st.boot.capabilities.vote===true){
      const f=node('form',null,{class:'form'}),ids=[{value:'',label:'Kein Clip'},...(pub.candidates||[]).map(i=>({value:i.clip_id,label:i.position+'. '+clipLabel(clips.get(i.clip_id))}))];
      const row=box('div','form-row');const ranks=[1,2,3].map(n=>{const s=editable(select(ids,pub.vote?.places?.find(v=>v.position===n)?.clip_id||''),canVote);row.append(control('Platz '+n,s));return s;});
      const note=editable(node('textarea'),canVote);note.value=pub.vote?.note||'';
      const save=writeButton('Ergebnis speichern',()=>{},!canVote);save.type='submit';
      f.append(node('p','Voting-Ergebnis',{class:'hint'}),row,control('Notiz',note),box('div','row-actions'));f.lastChild.append(save);
      f.addEventListener('submit',e=>{e.preventDefault();const places=ranks.map((s,i)=>({position:i+1,clip_id:s.value})).filter(p=>p.clip_id);if(!places.length||new Set(places.map(p=>p.clip_id)).size!==places.length){status('Für jeden Platz einen anderen Clip wählen.');return;}command('/publications/'+pub.publication_id+'/vote-results','POST',{revision:pub.vote?.revision??0,places,note:note.value});});section.append(f);
    }
  }else if(pub.state==='uncertain')section.append(node('p','Nicht klar, ob das Video online ist. Es wird nicht erneut hochgeladen; der Owner klärt das.',{class:'warn'}));
  panel.append(section);
  const epoch=st.epoch;
  mountPublicationControl(section,pub.publication_id,api.csrf,st.boot.capabilities,()=>st.epoch===epoch&&st.boot?.capabilities?.read===true&&!st.stale&&!st.busy&&!st.pending&&!st.recoveredKey,()=>refresh(true));
}
function showFilters(){const f=$('filters').elements;syncCreators();for(const k of ['editorial','rights','provider','tag','search'])f[k].value=st.filters[k]||'';f.date.value=(st.filters.date||'').slice(0,10);}
$('filters').addEventListener('submit',e=>{e.preventDefault();if(st.pending||st.busy)return showFilters();if((st.dirty||st.itemDrafts.size)&&!window.confirm('Lokalen Entwurf verwerfen?'))return showFilters();st.itemDrafts.clear();const f=new FormData(e.target);st.filters={};for(const k of ['creator','editorial','rights','provider','tag'])if(f.get(k))st.filters[k]=f.get(k);if(f.get('date'))st.filters.date=f.get('date')+'T00:00:00Z';st.filters.search=String(f.get('search')||'');st.clipPages=1;st.selected.clear();st.dirty=false;refresh(true);});
$('filters').addEventListener('change',e=>{if(e.target.tagName==='SELECT'||e.target.type==='date')$('filters').requestSubmit();});
$('filters').elements.search.addEventListener('search',()=>{if(!$('filters').elements.search.value)$('filters').requestSubmit();});
async function more(which){if(st.busy||st.pending||st.stale)return;const epoch=st.epoch,req=++st.readEpoch;try{const clips=which==='clips',cursor=clips?st.clipCursor:st.projectCursor;if(!cursor)return;const p=listPage(await api.list('/'+which,clips?st.filters:{},cursor));if(p.items.some(r=>r.guild_id!==api.guild))throw new ApiError(403);if(epoch!==st.epoch||req!==st.readEpoch)return;if(clips){st.clips=mergePage(st.clips,p.items,'clip_id');st.clipCursor=p.next_cursor;st.clipPages++;renderClips();}else{st.projects=mergePage(st.projects,p.items,'project_id');st.projectCursor=p.next_cursor;st.projectPages++;renderProjects();}}catch(e){report(e);}}
$('more-clips').addEventListener('click',()=>more('clips'));$('more-projects').addEventListener('click',()=>more('projects'));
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
