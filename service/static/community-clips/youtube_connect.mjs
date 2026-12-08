const base='/community-clips/owner/youtube/';
const notices={
 verbunden:'Der YouTube-Kanal ist verbunden.',
 getrennt:'Der YouTube-Kanal wurde getrennt.',
 abgebrochen:'Die Verbindung mit YouTube wurde abgebrochen. Es wurde nichts gespeichert.',
 abgelaufen:'Die Anfrage ist abgelaufen oder wurde schon benutzt. Bitte starte die Verbindung neu.',
 kanal_fehlt:'Zu diesem Google-Konto gibt es keinen YouTube-Kanal. Es wurde nichts gespeichert.',
 scope_fehlt:'Google hat nicht alle nötigen Rechte erteilt. Bitte erlaube beim Verbinden das Hochladen und Lesen von Videos.',
 kein_refresh:'Google hat keinen dauerhaften Zugang erteilt. Entferne den Zugriff in deinem Google-Konto und verbinde den Kanal neu.',
 schluessel_fehlt:'Die YouTube-Verbindung ist auf dem Server noch nicht eingerichtet. Bitte gib dem Team Bescheid.',
 berechtigung:'Du darfst die YouTube-Verbindung nicht ändern.',
 fehler:'Die Verbindung mit YouTube ist fehlgeschlagen. Es wurde nichts gespeichert.',
 fremd:'Nur der Owner oder die Person, die den Kanal verbunden hat, kann ihn ändern.',
 revoked:'Der Zugriff auf den YouTube-Kanal wurde bei Google entzogen. Bitte verbinde den Kanal neu.'
};
const section=document.getElementById('youtube');
let csrf='';
let shown='';
let seq=0;
function node(tag,text){const n=document.createElement(tag);if(text!==undefined)n.textContent=text;return n;}
function button(label,action,cls){const b=node('button',label);b.type='button';b.className=cls||'b';b.onclick=action;return b;}
function chip(text,tone){const n=node('span',text);n.className='chip';n.dataset.tone=tone;return n;}
const MONTHS=['Januar','Februar','März','April','Mai','Juni','Juli','August','September','Oktober','November','Dezember'];
function since(value){if(typeof value!=='string')return '';const m=/^(\d{2})\.(\d{2})\.(\d{4}) (\d{2}):(\d{2})$/.exec(value);if(!m)return value;const month=MONTHS[Number(m[2])-1];return month?Number(m[1])+'. '+month+' '+m[3]+', '+m[4]+':'+m[5]+' Uhr':value;}
function say(status,text){shown=text;status.textContent=text;}
function notice(code){return Object.prototype.hasOwnProperty.call(notices,code)?notices[code]:'';}
async function call(path,method){
 const init={method,credentials:'same-origin',redirect:'error',headers:{Accept:'application/json'}};
 if(method==='POST'){init.headers['Content-Type']='application/json';init.headers['X-CSRF-Token']=csrf;init.body='{}';}
 const r=await fetch(base+path,{...init,cache:'no-store'});
 let body={};try{body=await r.json();}catch{body={};}
 return {ok:r.ok,status:r.status,body};
}
function render(v){
 const status=node('p');status.setAttribute('role','status');status.setAttribute('aria-live','polite');status.textContent=shown;
 const head=node('header');head.append(node('h2','YouTube-Kanal'),chip(v.connected?'Verbunden':'Nicht verbunden',v.connected?'ok':'warn'));
 const date=v.connected?since(v.connected_at):'';
 const state=v.connected?node('p','Verbunden mit '+v.channel_title+(date?', seit '+date:'')+'.'):node('p','Es ist kein YouTube-Kanal verbunden. Ohne Verbindung kann das Studio keine Videos auf YouTube veröffentlichen.');
 const out=[head,state];
 if(!v.connected&&v.notice==='revoked')out.push(node('p',notices.revoked));
 if(!v.ready)out.push(node('p',notices.schluessel_fehlt));
 const connect=button('YouTube-Kanal verbinden',async()=>{
  connect.disabled=true;
  try{const r=await call('start','POST');if(r.ok&&r.body.data&&typeof r.body.data.authorize_url==='string'&&r.body.data.authorize_url.startsWith('https://accounts.google.com/')){location.assign(r.body.data.authorize_url);return;}say(status,notice(r.body.error)||notices.fehler);}
  catch{say(status,notices.fehler);}
  connect.disabled=false;
 },'b b-go');
 const locked=v.connected&&v.may_change!==true;
 if(locked)out.push(node('p',notices.fremd));
 connect.disabled=!v.ready||locked;
 const actions=node('div');actions.className='row-actions';if(!v.connected)actions.append(connect);out.push(actions);
 if(v.connected&&!locked){
  const disconnect=button('Trennen',async()=>{
   if(!confirm('YouTube-Kanal wirklich trennen? Neue Veröffentlichungen auf YouTube sind danach nicht mehr möglich.'))return;
   disconnect.disabled=true;
   try{const r=await call('disconnect','POST');if(r.ok){await load(notices.getrennt);return;}say(status,notice(r.body.error)||notices.fehler);}
   catch{say(status,notices.fehler);}
   disconnect.disabled=false;
  });
  actions.append(disconnect);
 }
 out.push(status);
 section.replaceChildren(...out);
 section.hidden=false;
}
async function load(message){
 if(message!==undefined)shown=message;
 const n=++seq;
 let r;
 try{r=await call('status','GET');}catch{return;}
 if(n!==seq)return;
 if(!r.ok||!r.body.data){section.hidden=true;section.replaceChildren();return;}
 csrf=typeof r.body.data.csrf_token==='string'?r.body.data.csrf_token:'';
 render(r.body.data);
}
const params=new URLSearchParams(location.search);
const code=params.get('youtube');
if(code!==null){params.delete('youtube');const q=params.toString();history.replaceState(null,'',location.pathname+(q?'?'+q:'')+location.hash);}
if(section){document.addEventListener('ccs-ops-refreshed',()=>load());load(code===null?'':notice(code)||notices.fehler);}
