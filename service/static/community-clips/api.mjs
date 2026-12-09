import {mediaBusyGet} from './delta_web_media_retry.mjs';
export class ApiError extends Error {
  constructor(status, body={}) { super(body.code || 'transport_error'); this.status=status; this.code=body.code; this.currentRevision=body.current_revision; }
}
export const uuid = v => typeof v === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(v);
export const revision = v => Number.isSafeInteger(v) && v >= 0;
export function guildFromPath(path) {
  const m=path.match(/^\/community-clips\/([1-9][0-9]{0,19})\/(?:index\.html)?$/);
  if (!m) throw new Error('Ungültiger Community-Pfad');
  return m[1];
}
export class Client {
  constructor(guild, transport=(...args)=>globalThis.fetch(...args), key=()=>crypto.randomUUID()) {
    if (!/^[1-9][0-9]{0,19}$/.test(guild)) throw new Error('guild');
    this.guild=guild; this.base='/api/community-clips/v1/guilds/'+guild; this.transport=transport; this.key=key; this.csrf=null;
  }
  async request(path,{method='GET',body,key,headers={},raw=false}={}) {
    if (!path.startsWith('/') || path.startsWith('//') || path.includes('..')) throw new Error('path');
    const h={Accept:'application/json',...headers};
    if(method!=='GET' && method!=='HEAD'){
      if(!this.csrf) throw new ApiError(403,{code:'csrf_missing'});
      h['X-CSRF-Token']=this.csrf; h['Idempotency-Key']=key||this.key();
      if(!raw) h['Content-Type']='application/json';
    }
    const r=await mediaBusyGet(this.transport,this.base+path,{method,headers:h,credentials:'same-origin',cache:'no-store',redirect:'error',body:body===undefined?undefined:raw?body:JSON.stringify(body)});
    if(method==='HEAD' && r.ok) return r;
    let j; try { j=await r.json(); } catch { throw new ApiError(r.status||502); }
    if(!r.ok) throw new ApiError(r.status,j);
    if(!Object.hasOwn(j,'data') || typeof j.request_id!=='string') throw new ApiError(502,{code:'invalid_envelope'});
    return j.data;
  }
  list(path,filters={},cursor=null){const q=new URLSearchParams();for(const [k,v] of Object.entries(filters))if(v)q.set(k,v);if(cursor)q.set('cursor',cursor);q.set('limit','50');return this.request(path+'?'+q);}
  mutate(path,method,body,key){return this.request(path,{method,body,key});}
}
export function mayEdit(cap,project){return cap?.edit===true && (!project || !['publishing','published'].includes(project.state));}
export const usable = clip => clip?.rights==='active' && clip?.asset==='ready';
export function ordered(project){return [...project.items].sort((a,b)=>a.position-b.position);}
export function reorder(project,id,delta){const ids=ordered(project).map(i=>i.item_id), i=ids.indexOf(id), j=i+delta;if(i<0||j<0||j>=ids.length)throw new Error('order');[ids[i],ids[j]]=[ids[j],ids[i]];return {item_ids:ids,revision:project.revision};}
export function publishBody(project,clips,form,settings,uploads){
  const items=ordered(project).filter(i=>i.included);
  if(project.state!=='ready'||!items.length||!items.every(i=>usable(clips.get(i.clip_id)))||!form.confirmed||!Object.values(form.checklist).every(x=>x===true)||!['credits','pitch','content_review'].every(k=>form.checklist[k]===true))throw new Error('Projekt, Rechte und Checkliste prüfen');
  if(!settings.target_channels.includes(form.target_channel_ref)||!['private','unlisted','public'].includes(form.visibility)||!form.title.trim())throw new Error('Titel, Kanal und Sichtbarkeit prüfen');
  const v=uploads.find(x=>x.kind==='final_video'&&x.upload_id===form.upload_id&&x.project_revision===project.revision);
  const t=form.thumbnail_upload_id && uploads.find(x=>x.kind==='thumbnail'&&x.upload_id===form.thumbnail_upload_id&&x.project_revision===project.revision);
  if(!v||form.thumbnail_upload_id&&!t)throw new Error('Datei für aktuelle Revision verifizieren');
  if(form.scheduled_at&&(form.visibility!=='public'||!Number.isFinite(Date.parse(form.scheduled_at))||Date.parse(form.scheduled_at)<=Date.now()))throw new Error('Termin prüfen');
  return {revision:project.revision,upload_id:v.upload_id,thumbnail_upload_id:t?t.upload_id:null,title:form.title,intro:form.intro||null,confirmed_item_ids:items.map(i=>i.item_id),target_channel_ref:form.target_channel_ref,visibility:form.visibility,scheduled_at:form.scheduled_at||null,checklist:form.checklist};
}
export function description(project,clips,settings,intro=''){
  const credits=ordered(project).filter(i=>i.included).map((i,n)=>{const c=clips.get(i.clip_id)?.credit||{};if(c.opt_out===true)return (n+1)+'. Ohne Namensnennung';return (n+1)+'. '+(c.name||'—')+' ('+(c.platform||'—')+')'+(c.profile_url?' – '+c.profile_url:'');});
  return intro+'\n\n'+(settings.community_pitch||'[Community-Pitch fehlt]')+'\n'+(settings.invite_url||'[Invite fehlt]')+'\n\nCredits:\n'+credits.join('\n')+'\n\nStimme für deinen Lieblingsclip in der Community ab.\n'+(settings.standard_hashtags||[]).join(' ');
}
export async function transfer(file, session, port, onProgress=()=>{}) {
  if(!uuid(session.upload_id)||!Number.isSafeInteger(session.chunk_bytes)||session.chunk_bytes<=0)throw new Error('upload protocol');
  let offset=await port.offset(session.upload_id);
  if(!Number.isSafeInteger(offset)||offset<0||offset>file.size)throw new Error('offset');
  while(offset<file.size){
    const end=Math.min(file.size,offset+session.chunk_bytes);
    const accepted=await port.chunk(session.upload_id,offset,file.slice(offset,end));
    if(accepted!==end)throw new Error('offset conflict; resume required');
    offset=accepted;onProgress(offset,file.size);
  }
  return port.complete(session.upload_id);
}
export const EDITORIAL={inbox:'Eingang',saved:'Gemerkt',selected:'Ausgewählt',used:'Verwendet',rejected:'Aussortiert'};
export const RIGHTS={pending:['Rechte ausstehend','warn'],revoked:['Rechte zurückgezogen','bad'],blocked:['Gesperrt','bad']};
export const PROJECT_STATE={draft:'Entwurf',preparing:'Vorbereitung',editing:'Schnitt',review:'Prüfung',ready:'Fertig',publishing:'Wird veröffentlicht',published:'Veröffentlicht',blocked:'Gesperrt'};
export const PUBLICATION_STATE={queued:'In Warteschlange',uploading:'Wird hochgeladen',processing:'Wird verarbeitet',private:'Privat hochgeladen',ready_to_publish:'Bereit',public:'Öffentlich',failed:'Fehlgeschlagen',uncertain:'Status unklar',cancelled:'Abgebrochen'};
export const ASSET={metadata:['Wird verarbeitet','warn'],fetching:['Wird verarbeitet','warn'],failed:['Fehlgeschlagen','bad'],archived:['Archiviert'],deleted:['Gelöscht','bad']};
export const VISIBILITY={private:'Privat',unlisted:'Nicht gelistet',public:'Öffentlich'};
export function duration(ms){if(!Number.isFinite(ms)||ms<=0)return '';const s=Math.round(ms/1000);return Math.floor(s/60)+':'+String(s%60).padStart(2,'0');}
export function day(value){const d=new Date(value);return Number.isNaN(d.getTime())?'':d.toLocaleDateString('de-DE');}
export function when(value){const d=new Date(value);return Number.isNaN(d.getTime())?'':d.toLocaleString('de-DE',{day:'numeric',month:'numeric',year:'numeric',hour:'2-digit',minute:'2-digit'})+' Uhr';}
export function bytes(value){const n=Number(value);if(!Number.isFinite(n)||n<0)return '';const [d,u]=n>=1073741824?[1073741824,'GB']:n>=1048576?[1048576,'MB']:[1024,'KB'];return new Intl.NumberFormat('de-DE',{maximumFractionDigits:1}).format(n/d)+' '+u;}
export function targetLabel(ref){const m=/^([a-z]+):(.+)$/.exec(String(ref));if(!m)return String(ref);const p={youtube:'YouTube',twitch:'Twitch',tiktok:'TikTok'}[m[1]]||m[1];return m[2]==='main'?p:p+' · '+m[2];}
export function studioTabs(cap,guild,current,enabled){const base='/community-clips/'+guild+'/',on=enabled===true;return [['studio','Studio',base,on&&cap?.read],['review','Prüfen',base+'ops.html',on&&(cap?.review||cap?.vote)],['team','Team','/community-clips/team/',cap?.team_read],['owner','Owner',base+'ops.html?owner',cap?.configure||cap?.roles_manage]].filter(t=>t[3]===true).map(([key,label,href])=>{const a=document.createElement('a');a.textContent=label;a.href=href;if(key===current)a.setAttribute('aria-current','page');return a;});}
