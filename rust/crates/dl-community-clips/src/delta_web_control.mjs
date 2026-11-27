// Shared Studio adapter. Server projection, permission, revision and generation
// are authoritative; never infer a successful external publication from a request.
const operations=new Map();
export function mountPublicationControl(root,id,csrf,cap,isCurrent,refresh){
  if(!/^[0-9a-f-]{36}$/i.test(id)||!cap?.read)return;
  const section=document.createElement('section');root.append(section);
  const node=(tag,label)=>{const e=document.createElement(tag);e.textContent=label;return e;};
  const status=node('p','Veröffentlichungsstatus wird geladen …');status.setAttribute('role','status');section.append(status);
  const path='/community-clips/studio/control/api/publications/'+id;
  const entry=operations.get(id)||{pending:null,busy:false};operations.set(id,entry);
  const valid=()=>section.isConnected&&isCurrent();
  async function request(body){
    const r=await fetch(path,{method:body?'POST':'GET',credentials:'same-origin',cache:'no-store',redirect:'error',headers:body?{'Content-Type':'application/json','X-CSRF-Token':csrf}:{Accept:'application/json'},body:body?JSON.stringify(body):undefined});
    if(!r.ok)throw Error('HTTP '+r.status);
    const v=await r.json();if(!v||!Object.hasOwn(v,'data'))throw Error('Antwort unklar');return v.data;
  }
  const controls=document.createElement('div');section.append(controls);
  async function send(command){
    if(entry.busy||!valid()||(!command&&!entry.pending))return;
    if(!entry.pending)entry.pending={operation_id:crypto.randomUUID(),command};
    entry.busy=true;controls.replaceChildren();
    try{await request(entry.pending);entry.pending=null;if(valid()){status.textContent='Anfrage bestätigt. Aktueller Serverstatus wird geladen.';await refresh();}}
    catch(e){if(valid()){status.textContent='Anfrage nicht bestätigt: '+e.message+'. Keine automatische Wiederholung.';const b=node('button','Denselben Vorgang erneut prüfen');b.type='button';b.onclick=()=>void send(command);controls.append(b);}}
    finally{entry.busy=false;}
  }
  void (async()=>{try{
    const v=await request();if(!valid())return;
    if(!Number.isSafeInteger(v?.revision)||v.revision<0||!Number.isSafeInteger(v.generation)||v.generation<0||!Array.isArray(v.allowed_actions))throw Error('Status unklar');
    status.textContent='Serverstatus: '+String(v.state??'unbekannt')+(typeof v.scheduled_at==='string'?' · Termin: '+new Date(v.scheduled_at).toLocaleString('de-DE',{timeZoneName:'short'}):'');
    if(entry.pending){status.textContent='Vorheriger Vorgang nicht bestätigt. Keine neue Aktion bis zur Klärung.';const b=node('button','Denselben Vorgang erneut prüfen');b.type='button';b.onclick=()=>void send(entry.pending?.command);controls.append(b);return;}
    const base={revision:v.revision,generation:v.generation};
    for(const [action,label,permission] of [['approve','Freigeben','approve'],['schedule','Termin planen','schedule'],['reschedule','Termin ändern','schedule'],['cancel','Abbrechen','schedule']]){
      if(!cap[permission]||!v.allowed_actions.includes(action))continue;
      const row=document.createElement('div'),b=node('button',label);b.type='button';let date=null;
      if(action==='schedule'||action==='reschedule'){date=document.createElement('input');date.type='datetime-local';date.setAttribute('aria-label','Termin in lokaler Zeitzone');row.append(date,node('span',Intl.DateTimeFormat().resolvedOptions().timeZone));}
      b.onclick=()=>{if(!valid()||entry.busy||entry.pending)return;const command={action,...base};if(action==='approve')command.confirmed=true;if(date){const d=new Date(date.value);if(!Number.isFinite(d.getTime())||d<=new Date()){status.textContent='Bitte einen zukünftigen Termin wählen.';return;}command.scheduled_at=d.toISOString();command.timezone=Intl.DateTimeFormat().resolvedOptions().timeZone;}if(confirm(label+'?'))void send(command);};row.append(b);controls.append(row);
    }
  }catch(e){if(valid()){status.textContent='Freigabe und Terminsteuerung nicht verfügbar: '+e.message;controls.replaceChildren();}}})();
}
