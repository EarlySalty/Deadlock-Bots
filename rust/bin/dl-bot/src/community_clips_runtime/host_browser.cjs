// Test-only browser fixture; run exclusively in the network-isolated host suite.
const assert=require('node:assert/strict');
const http=require('node:http');const net=require('node:net');const https=require('node:https');const fs=require('node:fs');const path=require('node:path');
const {chromium}=require('/home/nathanael/repos/Deadlock-Twitch-Bot/bot/dashboard_v2/node_modules/playwright-core');
const port=process.argv[2], simulatorPort=Number(process.argv[3]); assert(Number.isInteger(simulatorPort)&&simulatorPort>0); const admin='https://deutsche-deadlock-community.de', user=admin;
const boot='/api/community-clips/v1/guilds/123/dashboard';
(async()=>{
 // Explicit loopback CONNECT proxy preserves the original TLS SNI and browser origin.
 // No DNS resolution or non-loopback connection is performed.
 let callback='/community-clips/oauth-complete';
 const oauth=https.createServer({key:fs.readFileSync(path.join(process.env.HOME,'fixture.key')),cert:fs.readFileSync(path.join(process.env.HOME,'fixture.crt'))},(req,res)=>{
  if(req.url!=='/oauth2/authorize?state=fixture'){res.writeHead(404);res.end();return;}
  res.writeHead(302,{location:user+callback+'?state_id=fixture'});res.end();
 });
 await new Promise(resolve=>oauth.listen(0,'127.0.0.1',resolve));
 const proxy=http.createServer((req,res)=>{res.writeHead(403);res.end();});
 proxy.on('connect',(req,client,head)=>{
  if(!['admin.deutsche-deadlock-community.de:443','deutsche-deadlock-community.de:443','discord.com:443'].includes(req.url)){client.end('HTTP/1.1 403 Forbidden\r\n\r\n');return;}
  const upstream=net.connect(req.url==='discord.com:443'?oauth.address().port:Number(port),'127.0.0.1',()=>{client.write('HTTP/1.1 200 Connection Established\r\n\r\n');if(head.length)upstream.write(head);client.pipe(upstream);upstream.pipe(client);});
  upstream.on('error',e=>{console.log('upstream fixture',e.code);client.destroy()});client.on('error',()=>upstream.destroy());client.on('close',()=>upstream.destroy());
 });
 await new Promise(resolve=>proxy.listen(0,'127.0.0.1',resolve));
 const browser=await chromium.launch({executablePath:'/usr/local/bin/google-chrome',headless:true,args:['--no-sandbox','--disable-dev-shm-usage','--disable-background-networking','--disable-default-apps','--disable-sync','--no-first-run','--proxy-server=http://127.0.0.1:'+proxy.address().port]});
 try{
  const c=await browser.newContext({ignoreHTTPSErrors:true});
  await c.route('**/*',async r=>{
   const u=new URL(r.request().url());
   if(u.origin==='https://discord.com'&&u.pathname==='/oauth2/authorize')return r.continue();
   if([admin,user].includes(u.origin))return r.continue();
   return r.abort();
  });
  const p=await c.newPage();
  // Real self login first, then editorial login on the identical HTTPS origin.
  await p.goto(user+'/community-clips/login');
  assert.equal(new URL(p.url()).origin,user);
  const userCookie=(await c.cookies(user)).find(x=>x.name==='__Host-ccs_session');
  assert(userCookie&&userCookie.secure&&userCookie.httpOnly&&userCookie.sameSite==='Lax'&&userCookie.path==='/');
  assert.equal(await p.evaluate(async boot=>(await fetch(boot)).status,boot),401);
  assert.equal((await c.cookies(user)).filter(x=>x.name==='__Host-ccs_studio_session').length,0);
  const selfCsrf=await p.evaluate(async()=>{const r=await fetch('/community-clips/session');if(!r.ok||r.headers.get('cache-control')!=='no-store')throw Error('self session');return (await r.json()).csrf_token;});
  assert.equal(await p.evaluate(async()=> (await fetch('/community-clips/studio/login?next=https%3A%2F%2Fexample.invalid',{redirect:'manual'})).status),403);
  callback='/community-clips/studio/oauth-complete';
  await p.goto(admin+'/community-clips/studio/login');
  assert.equal(new URL(p.url()).origin,admin);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot)).status,boot),200);
  const adminCookie=(await c.cookies(admin)).find(x=>x.name==='__Host-ccs_studio_session');
  assert(adminCookie&&adminCookie.secure&&adminCookie.httpOnly&&adminCookie.sameSite==='Lax'&&adminCookie.path==='/');
  assert.notEqual(userCookie.value,adminCookie.value);
  const studioCsrf=await p.evaluate(async()=>{const r=await fetch('/community-clips/studio/session');if(!r.ok||r.headers.get('cache-control')!=='no-store')throw Error('studio session');return (await r.json()).csrf_token;});
  assert.notEqual(selfCsrf,studioCsrf);
  assert.equal(await p.evaluate(async csrf=>(await fetch('/community-clips/studio/logout',{method:'POST',headers:{'X-CSRF-Token':csrf}})).status,selfCsrf),403);
  assert.equal(await p.evaluate(async csrf=>(await fetch('/community-clips/logout',{method:'POST',headers:{'X-CSRF-Token':csrf}})).status,studioCsrf),403);
  assert.equal(await p.evaluate(async()=> (await fetch('/community-clips/studio/oauth-complete?state_id=fixture',{redirect:'manual'})).status),403);
  assert.equal(await p.evaluate(async()=> (await fetch('/api/community-clips/v1/guilds/456/dashboard')).status)>=400,true);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot.replace('/dashboard','/projects'),{method:'POST',headers:{'Content-Type':'application/json'},body:'{}'})).status,boot),403);
  // Ten real studio documents; separate contexts prevent hidden background tabs
  // from being mistaken for ten active SSE clients.
  const sessions=await Promise.all(Array.from({length:10},()=>browser.newContext({ignoreHTTPSErrors:true})));
  const cookies=await c.cookies(admin);
  const tabs=await Promise.all(sessions.map(async ctx=>{
   await ctx.addCookies(cookies);
   await ctx.route('**/*',r=>new URL(r.request().url()).origin===admin?r.continue():r.abort());
   return ctx.newPage();
  }));
  const observations=tabs.map(()=>({sse:0,forbidden:0,unavailable:0}));
  for (let i=0;i<tabs.length;i++) tabs[i].on('response',r=>{
   const o=observations[i], u=new URL(r.url());
   if(u.pathname.endsWith('/dashboard/events')&&r.status()===200)o.sse++;
   if(u.pathname.startsWith('/api/community-clips/')){
    if(r.status()===403)o.forbidden++;
    if(r.status()===503)o.unavailable++;
   }
  });
  const control=async phase=>{
   const r=await fetch('http://127.0.0.1:'+simulatorPort+'/fixture/'+phase);
   assert.equal(r.status,200);return r.json();
  };
  const loadStart=Date.now();
  // Stagger cold starts, then exercise all ten connected tabs together.
  for(let i=0;i<tabs.length;i+=2)await Promise.all(tabs.slice(i,i+2).map(async t=>{
   const r=await t.goto(admin+'/community-clips/123/');
   assert.equal(r.status(),200);
   await t.locator('#content').waitFor({state:'visible',timeout:30000});
   assert.equal(await t.evaluate(()=>document.hidden),false);
  }));
  const loadMs=Date.now()-loadStart;
  const baseline=await control('stats');
  for (const phase of [1,0,2,0]) {
   const before=await control('control/'+phase);
   const start=Date.now();
   if(phase===0){
    await Promise.all(tabs.map(t=>t.locator('#content').waitFor({state:'visible',timeout:35000})));
   }else{
    await Promise.all(tabs.map(t=>t.locator('#content').waitFor({state:'hidden',timeout:35000})));
   }
   const after=await control('stats');
   console.log(JSON.stringify({phase,convergence_ms:Date.now()-start,member_calls:after.member_calls-before.member_calls}));
  }
  assert(observations.every(o=>o.sse>0&&o.forbidden===0&&o.unavailable>0),JSON.stringify(observations));
  console.log(JSON.stringify({initial_load_ms:loadMs,member_calls_total:(await control('stats')).member_calls-baseline.member_calls,observations}));
  await Promise.all(sessions.map(ctx=>ctx.close()));
  await p.goto(admin+'/community-clips/team/');
  const ack=p.getByRole('button',{name:'Kenntnisnahme bestätigen',exact:true});
  await ack.waitFor({timeout:10000});
  await ack.click();
  await p.getByText('Bestätigt:',{exact:false}).waitFor();
  await p.reload();
  await p.getByText('Bestätigt:',{exact:false}).waitFor();
  assert.equal(await ack.count(),0);
  console.log('Real inbox browser ACK/reload passed');
  // Logging out one audience must not terminate the other.
  assert.equal(await p.evaluate(async csrf=>(await fetch('/community-clips/logout',{method:'POST',headers:{'X-CSRF-Token':csrf}})).status,selfCsrf),204);
  assert.equal(await p.evaluate(async()=> (await fetch('/community-clips/session')).status),401);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot)).status,boot),200);
  assert.equal(await p.evaluate(async csrf=>(await fetch('/community-clips/studio/logout',{method:'POST',headers:{'X-CSRF-Token':csrf}})).status,studioCsrf),204);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot)).status,boot),401);
  console.log('Same-origin browser OAuth/audience/cookies/CSRF/IDOR/10 concurrent tabs: passed');
 }finally{await browser.close();proxy.close();oauth.close();}
})().catch(e=>{console.error(e);process.exitCode=1});
