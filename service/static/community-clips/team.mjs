const $=id=>document.getElementById(id);
const el=(tag,t)=>{const x=document.createElement(tag);x.textContent=String(t);return x;};
let busy=false,epoch=0,timer;
async function req(path,method='GET',csrf){
 const headers={Accept:'application/json'};
 if(csrf)headers['X-CSRF-Token']=csrf;
 const r=await fetch('/community-clips/'+path,{method,headers,credentials:'same-origin',cache:'no-store',redirect:'error'});
 if(!r.ok)throw new Error('HTTP '+r.status);
 return r.status===204?null:await r.json();
}
function reset(){ $('health').replaceChildren();$('alerts').replaceChildren(); }
async function refresh(){
 if(busy||document.hidden)return;
 busy=true;const n=++epoch;
 try{
  const [{csrf_token},{data}]=await Promise.all([req('studio/session'),req('team/inbox')]);
  if(n!==epoch||document.hidden)return;
  reset();
  for(const [k,v] of Object.entries({...data.health,...data.storage,active_issues:data.active_issues})){
   $('health').append(el('dt',k),el('dd',typeof v==='object'?JSON.stringify(v):v));
  }
  for(const a of data.alerts){
   const row=document.createElement('article');
   row.append(el('h3',a.kind+(a.code?' · '+a.code:'')),el('p',a.created_at+' · '+a.delivery+' · '+a.alert_id));
   if(a.acknowledged_at)row.append(el('p','Bestätigt: '+a.acknowledged_at));
   else if(data.can_ack===true){
    const b=el('button','Kenntnisnahme bestätigen');b.type='button';
    b.onclick=async()=>{
     if(busy||document.hidden||n!==epoch)return;
     busy=true;b.disabled=true;
     try{await req('team/inbox/'+encodeURIComponent(a.alert_id)+'/ack','POST',csrf_token);}
     catch(e){$('status').textContent='Bestätigung nicht sicher: '+e.message;}
     finally{busy=false;await refresh();}
    };
    row.append(b);
   }
   $('alerts').append(row);
  }
  if(!data.alerts.length)$('alerts').append(el('p','Keine Meldungen.'));
  $('status').textContent='Aktueller Serverstand.';
 }catch(e){if(n===epoch){reset();$('status').textContent='Team-Inbox nicht verfügbar: '+e.message;}}
 finally{busy=false;}
}
$('reload').onclick=refresh;
document.addEventListener('visibilitychange',()=>{if(document.hidden){epoch++;reset();}else refresh();});
const poll=async()=>{await refresh();timer=setTimeout(poll,25000);};
addEventListener('pagehide',()=>{epoch++;clearTimeout(timer);reset();});
await poll();
