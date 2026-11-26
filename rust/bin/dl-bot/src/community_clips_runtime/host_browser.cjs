// Test-only browser fixture; run exclusively in the network-isolated host suite.
const assert=require('node:assert/strict');
const http=require('node:http');const net=require('node:net');const https=require('node:https');const fs=require('node:fs');const path=require('node:path');
const {chromium}=require('/home/nathanael/repos/Deadlock-Twitch-Bot/bot/dashboard_v2/node_modules/playwright-core');
const port=process.argv[2], admin='https://admin.deutsche-deadlock-community.de', user='https://deutsche-deadlock-community.de';
const boot='/api/community-clips/v1/guilds/123/dashboard';
(async()=>{
 // Explicit loopback CONNECT proxy preserves the original TLS SNI and browser origin.
 // No DNS resolution or non-loopback connection is performed.
 let target=admin;
 const oauth=https.createServer({key:fs.readFileSync(path.join(process.env.HOME,'fixture.key')),cert:fs.readFileSync(path.join(process.env.HOME,'fixture.crt'))},(req,res)=>{
  if(req.url!=='/oauth2/authorize?state=fixture'){res.writeHead(404);res.end();return;}
  res.writeHead(302,{location:target+'/community-clips/oauth-complete?state_id=fixture'});res.end();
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
  await p.goto(admin+'/community-clips/login');
  assert.equal(new URL(p.url()).origin,admin);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot)).status,boot),200);
  const adminCookie=(await c.cookies(admin)).find(x=>x.name==='__Host-ccs_session');
  assert(adminCookie&&adminCookie.secure&&adminCookie.httpOnly&&adminCookie.sameSite==='Lax'&&adminCookie.path==='/');
  assert.equal((await c.cookies(user)).filter(x=>x.name==='__Host-ccs_session').length,0);
  assert.equal(await p.evaluate(async()=> (await fetch('/api/community-clips/v1/guilds/456/dashboard')).status)>=400,true);
  assert.equal(await p.evaluate(async boot=>(await fetch(boot.replace('/dashboard','/projects'),{method:'POST',headers:{'Content-Type':'application/json'},body:'{}'})).status,boot),403);
  const tabs=await Promise.all(Array.from({length:10},()=>c.newPage()));
  const statuses=await Promise.all(tabs.map(async t=>{const r=await t.goto(admin+boot);return r.status()}));
  assert.deepEqual(statuses,Array(10).fill(200));
  await Promise.all(tabs.map(t=>t.close()));
  target=user;
  await p.goto(user+'/community-clips/login');
  assert.equal(new URL(p.url()).origin,user);
  assert.equal(await p.evaluate(async()=> (await fetch('/community-clips/session')).status),200);
  assert([403,404].includes(await p.evaluate(async boot=>(await fetch(boot)).status,boot)));
  const userCookie=(await c.cookies(user)).find(x=>x.name==='__Host-ccs_session');
  assert(userCookie&&userCookie.secure&&userCookie.httpOnly&&userCookie.value!==adminCookie.value);
  console.log('Browser OAuth/cookies/CSRF/IDOR/10 concurrent tabs: passed');
 }finally{await browser.close();proxy.close();oauth.close();}
})().catch(e=>{console.error(e);process.exitCode=1});
