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
const el=(tag,text,cls)=>{const n=document.createElement(tag);if(text!=null)n.textContent=String(text);if(cls)n.className=cls;return n;};
const day=v=>{const d=new Date(v);return Number.isNaN(d.getTime())?'':d.toLocaleDateString('de-DE',{day:'numeric',month:'numeric',year:'numeric'});};
const when=v=>{const d=new Date(v);return Number.isNaN(d.getTime())?'':d.toLocaleString('de-DE',{day:'numeric',month:'numeric',hour:'2-digit',minute:'2-digit'})+' Uhr';};
const unit=(n,one,many)=>{const v=Math.round(n*10)/10;return v.toLocaleString('de-DE')+' '+(v===1?one:many);};
const span=s=>s<3600?unit(Math.max(1,s/60),'Minute','Minuten'):s<86400?unit(s/3600,'Stunde','Stunden'):unit(s/86400,'Tag','Tage');
const TIE={shared_rank:'Gleichstand teilt Platz',publication_position:'Gleichstand nach Reihenfolge'};
const STATE={open:'Läuft',finalized:'Ausgewertet',cancelled:'Abgebrochen'};
export function mountVoteManagement(parent,view,{mutate,confirmAction=globalThis.confirm}={}){
 if(!Array.isArray(view?.publications)||!Array.isArray(view.policies))throw Error('Voting-Stand ungültig.');
 const box=el('section',null,'card'),h=el('h2','Abstimmungen');box.append(h);
 const policies=view.policies.filter(p=>positive(p.version)&&positive(p.max_choices)&&positive(p.duration_seconds)&&p.eligibility==='current_member'&&['shared_rank','publication_position'].includes(p.tie_rule));
 const action=(label,call,cls='b',question=label+'?')=>{const b=el('button',label,cls);b.type='button';b.onclick=async()=>{if(!confirmAction(question))return;b.disabled=true;try{await call();}finally{b.disabled=false;}};return b;};
 const list=el('div',null,'list');let shown=0,waiting=0;
 for(const row of view.publications){
  if(!uuid(row.publication_id)||!uuid(row.event_id)||!positive(row.generation))continue;
  const card=el('div',null,'line');card.append(el('strong','Video vom '+day(row.public_at)));
  const policy=policies.find(p=>row.mode==='web'&&p.version===row.policy_version);
  if(row.contest_id===null&&policy){
   card.append(el('span',policy.max_choices+(policy.max_choices===1?' Stimme':' Stimmen')+' · '+span(policy.duration_seconds)+' · '+TIE[policy.tie_rule],'hint'),action('Abstimmung starten',()=>mutate(root,openBody(row,policy.version)),'b b-go'));
  }else if(uuid(row.contest_id)){
   card.append(el('span',(STATE[row.state]||'Unbekannt')+(row.state==='open'&&row.closes_at?' bis '+when(row.closes_at):''),'hint'));
   if(row.state==='open'){
    if(row.can_finalize===true)card.append(action('Auswerten',()=>{const c=contestCommand(row,'finalize');return mutate(c.path,c.body);},'b b-go'));
    card.append(action('Abbrechen',()=>{const c=contestCommand(row,'cancel');return mutate(c.path,c.body);},'b b-bad','Abstimmung abbrechen?'));
   }
   if(row.state==='finalized'&&Array.isArray(row.result)){
    const ol=el('ol');for(const r of row.result){if(uuid(r.clip_id)&&positive(r.rank)&&Number.isSafeInteger(r.votes)&&r.votes>=0)ol.append(el('li',r.rank+'. Platz: Clip '+r.position+' ('+r.votes+(r.votes===1?' Stimme)':' Stimmen)')));}card.append(ol);
   }
  }else{if(row.contest_id===null)waiting++;continue;}
  list.append(card);shown++;
 }
 if(!policies.length)box.append(el('p','Keine Abstimmungsregel freigegeben.','hint'));
 if(!shown&&!(waiting&&!policies.length))box.append(el('p',waiting?'Für die öffentlichen Videos passt keine freigegebene Abstimmungsregel.':'Abstimmungen erscheinen hier, sobald ein Video öffentlich ist.','hint'));
 else box.append(list);
 parent.append(box);
}
