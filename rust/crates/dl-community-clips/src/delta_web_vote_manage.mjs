// Editorial vote management: all decisions require explicit server capability,
// exact durable PublicConfirmed identity, and approved policy. No user key.
const uuid=v=>typeof v==='string'&&/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(v);
const positive=v=>Number.isSafeInteger(v)&&v>0;
const revision=v=>Number.isSafeInteger(v)&&v>=0;
const root='/community-clips/studio/vote/api/contests';
export function openBody(row,policy){
 if(!uuid(row?.publication_id)||!uuid(row.event_id)||!positive(row.generation)||!positive(policy)||row.contest_id!==null||row.mode!=='web'||row.policy_version!==policy)throw Error('Ungültige Bestätigung oder Regel.');
 return {publication_id:row.publication_id,event_id:row.event_id,generation:row.generation,policy_version:policy};
}
export function contestCommand(row,action){
 if(!uuid(row?.contest_id)||!revision(row.revision)||row.state!=='open'||!['cancel','finalize'].includes(action)||action==='finalize'&&row.can_finalize!==true)throw Error('Aktion nicht verfügbar.');
 return {path:root+'/'+row.contest_id+'/'+action,body:{revision:row.revision}};
}
const el=(tag,text)=>{const n=document.createElement(tag);if(text!=null)n.textContent=String(text);return n;};
export function mountVoteManagement(parent,view,{mutate,confirmAction=globalThis.confirm}={}){
 if(!Array.isArray(view?.publications)||!Array.isArray(view.policies))throw Error('Voting-Stand ungültig.');
 const box=el('section'),h=el('h3','Website-Abstimmungen');box.append(h);
 const policies=view.policies.filter(p=>positive(p.version)&&positive(p.max_choices)&&positive(p.duration_seconds)&&p.eligibility==='current_member'&&['shared_rank','publication_position'].includes(p.tie_rule));
 if(!policies.length)box.append(el('p','Keine genehmigte Abstimmungsregel; neue Abstimmungen bleiben gesperrt.'));
 const action=(label,call)=>{const b=el('button',label);b.type='button';b.onclick=async()=>{if(!confirmAction(label+'?'))return;b.disabled=true;try{await call();}finally{b.disabled=false;}};return b;};
 for(const row of view.publications){
  if(!uuid(row.publication_id)||!uuid(row.event_id)||!positive(row.generation))continue;
  const card=el('article');card.append(el('p','Veröffentlichung '+row.publication_id),el('p','Öffentlich bestätigt: '+String(row.public_at)));
  const policy=policies.find(p=>row.mode==='web'&&p.version===row.policy_version);
  if(row.contest_id===null&&policy){
   card.append(el('p','Gebundene Regel '+policy.version+' · '+policy.max_choices+' Stimme(n) · '+policy.duration_seconds+' Sekunden · '+policy.tie_rule),action('Abstimmung eröffnen',()=>mutate(root,openBody(row,policy.version))));
  }else if(uuid(row.contest_id)){
   card.append(el('p','Status: '+String(row.state)+' · Ende: '+String(row.closes_at)));
   if(row.state==='open'){
    if(row.can_finalize===true)card.append(action('Abstimmung auswerten',()=>{const c=contestCommand(row,'finalize');return mutate(c.path,c.body);}));
    card.append(action('Abstimmung abbrechen',()=>{const c=contestCommand(row,'cancel');return mutate(c.path,c.body);}));
   }
   if(row.state==='finalized'&&Array.isArray(row.result)){
    const list=el('ol');for(const r of row.result){if(uuid(r.clip_id)&&positive(r.rank)&&Number.isSafeInteger(r.votes)&&r.votes>=0)list.append(el('li','Rang '+r.rank+' · Clip '+r.position+' · '+r.votes+' Stimmen'));}card.append(list);
   }
  }
  box.append(card);
 }
 parent.append(box);
}
