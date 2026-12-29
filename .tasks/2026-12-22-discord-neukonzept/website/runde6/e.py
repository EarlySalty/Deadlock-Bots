import json,pathlib,html,re
from lib import FONT,H,A,b64,B
esc=html.escape
W=str(B)+"/"
logo=re.search(r'src="([^"]+)"',__import__("v").header()).group(1)
def tag(h):
    t=(h.get("tag") or "").replace(" — ",", ").replace("—",",").replace("Frontline-Pick","Pick für ganz vorne")
    return t
items=[]
for h in sorted(H,key=lambda x:x["n"].lower()):
    s=A[h["n"]]["s"];items.append(dict(n=h["n"],s=s,r=h.get("role") or "",d=h.get("dif") or "",t=tag(h)))
def li(h,i):
    return f'<li data-r="{esc(h["r"])}" data-d="{esc(h["d"])}"><button type=button data-i={i} aria-pressed={"true" if i==0 else "false"}><img src="{W}e/{h["s"]}_strip.webp" width=280 height=380 alt=""><b>{esc(h["n"])}</b></button></li>'
roles=["Carry","Mage","Skirmisher","Initiator","Tank","Defender","Support"];difs=["Einsteiger","Fortgeschritten","Schwer"]
fb=lambda k,l,a:"".join(f'<button type=button data-{k}="{x if j else ""}" aria-pressed={"false" if j else "true"}>{x}</button>' for j,x in enumerate([a]+l))
css=FONT+'''
*{box-sizing:border-box;margin:0}html{padding:0!important}body{background:#17161a;color:#f6ead2;font:18px/1.55 Man;overflow-x:hidden}
button{font:inherit;color:inherit;background:none;border:0;cursor:pointer;padding:0}a{color:inherit;text-decoration:none}img{display:block}
:focus-visible{outline:3px solid #f6ead2;outline-offset:3px}
.st{position:relative;height:500px;overflow:hidden;isolation:isolate;clip-path:polygon(0 0,100% 0,100% calc(100% - 6px),99.81% calc(100% - 10px),99.24% calc(100% - 16px),98.43% calc(100% - 10px),96.97% calc(100% - 7px),95.23% calc(100% - 16px),94.66% calc(100% - 10px),93.04% calc(100% - 13px),92.37% calc(100% - 2px),91.53% calc(100% - 10px),89.58% calc(100% - 16px),87.77% calc(100% - 2px),86.89% calc(100% - 7px),84.95% calc(100% - 7px),83.31% calc(100% - 16px),82.10% calc(100% - 4px),80.31% calc(100% - 13px),79.38% calc(100% - 2px),77.97% calc(100% - 2px),75.66% calc(100% - 7px),73.92% calc(100% - 2px),71.79% calc(100% - 7px),69.42% calc(100% - 7px),68.20% calc(100% - 10px),65.74% calc(100% - 4px),64.99% calc(100% - 4px),63.18% calc(100% - 4px),62.59% calc(100% - 10px),60.32% calc(100% - 13px),59.05% calc(100% - 10px),57.40% calc(100% - 2px),55.12% calc(100% - 7px),52.63% calc(100% - 2px),50.08% calc(100% - 7px),49.21% calc(100% - 16px),47.70% calc(100% - 4px),45.74% calc(100% - 10px),43.52% calc(100% - 7px),42.88% calc(100% - 7px),40.96% calc(100% - 13px),39.23% calc(100% - 13px),38.09% calc(100% - 7px),37.04% calc(100% - 4px),35.67% calc(100% - 7px),34.54% calc(100% - 10px),33.63% calc(100% - 16px),31.15% calc(100% - 4px),29.34% calc(100% - 16px),27.70% calc(100% - 4px),26.55% calc(100% - 7px),24.21% calc(100% - 4px),21.70% calc(100% - 4px),20.76% calc(100% - 2px),20.25% calc(100% - 4px),18.82% calc(100% - 13px),18.03% calc(100% - 2px),17.19% calc(100% - 10px),16.31% calc(100% - 7px),15.36% calc(100% - 16px),14.33% calc(100% - 13px),12.69% calc(100% - 10px),10.37% calc(100% - 10px),9.63% calc(100% - 4px),7.77% calc(100% - 4px),5.64% calc(100% - 10px),5.08% calc(100% - 13px),3.21% calc(100% - 16px),1.04% calc(100% - 7px),0.00% calc(100% - 13px))}
.st .bg{position:absolute;right:0;top:0;width:100%;height:100%;object-fit:cover;object-position:right center;z-index:-2}
.st:before{content:"";position:absolute;inset:0;z-index:-1;background:linear-gradient(90deg,#0d0d1000 10%,#0d0d1099 24%,#0d0d1066 46%,#0d0d1000 62%),linear-gradient(#0d0d10b0,#0d0d1000 22%)}
header{display:flex;justify-content:space-between;align-items:center;padding:18px 56px;font:21px BC}header a{display:flex;gap:12px;align-items:center}header img{width:42px}nav{display:flex;gap:30px}
.who{position:absolute;left:0;right:0;bottom:0;display:flex;align-items:flex-end;gap:52px}
.who .p{width:280px;height:380px;flex:none;align-self:flex-end;-webkit-mask:linear-gradient(90deg,#000 84%,#0000 99%);mask:linear-gradient(90deg,#000 84%,#0000 99%)}.who .tx{padding-bottom:62px;max-width:620px}
.nm{height:150px;max-width:600px;object-fit:contain;object-position:left bottom}
.tx p{font:28px/1.2 BC;margin-top:22px}.tx p+p{font:19px/1.5 Man;margin-top:6px;max-width:23em}.tx p{text-shadow:0 1px 3px #0d0d10,0 0 16px #0d0d10}
main{position:relative;padding:44px 0 70px}
.hd{display:flex;justify-content:space-between;align-items:flex-end;gap:40px;padding:0 56px 26px}h1{font:50px/1.16 Sk;max-width:11em}nav [aria-current]{box-shadow:0 5px 0 -1px #d9532c}
.fi{display:grid;gap:10px;justify-items:end}.fi div{position:relative;display:flex;flex-wrap:wrap;gap:2px}.fi button{font:20px BC;padding:7px 13px 8px;color:#c9c3b8}.fi button[aria-pressed=true]{background:#f6ead2;color:#17161a}.fi button:hover{color:#fff}.fi button[aria-pressed=true]:hover{color:#17161a}
ul{list-style:none;padding:0 16px;display:grid;grid-template-columns:repeat(11,1fr);gap:7px}
li{min-width:0}li button{position:relative;display:block;width:100%;height:228px;overflow:hidden;clip-path:polygon(0 3%,100% 0,100% 97%,0 100%)}
li:nth-child(even) button{clip-path:polygon(0 0,100% 3%,100% 100%,0 97%)}
li img{width:100%;height:100%;object-fit:cover;object-position:50% 20%;transition:transform .25s cubic-bezier(.2,.8,.3,1)}
li b{position:absolute;left:0;right:0;bottom:0;padding:44px 4px 12px;font:19px/1 BC;font-weight:400;text-align:center;background:linear-gradient(#0000,#0c0b0ee0 68%)}
li button[aria-pressed=true] b{background:#f6ead2;color:#17161a;padding:9px 4px 13px}
@media(hover:hover){li button:hover img{transform:scale(1.06)}}
li.off{order:1}li.off img{filter:grayscale(1) brightness(.26)}li.off b{color:#a9a398}li.off button:hover img,li.off button:focus-visible img{filter:none}
.no{padding:20px 56px}
@media(prefers-reduced-motion:reduce){li img{transition:none}}
@media(max-width:700px){header{padding:14px 18px;font-size:19px}header img{width:36px}nav a:not(.mb){display:none}.st{height:520px}.st .bg{object-position:72% center}
.who{height:auto;top:76px;display:block}.who .p{width:206px;height:280px;margin-left:0;-webkit-mask:linear-gradient(#000 66%,#0000 97%);mask:linear-gradient(#000 66%,#0000 97%)}.who .tx{position:absolute;left:18px;right:18px;bottom:22px;padding:0}.nm{height:78px;max-width:270px}.tx p{font-size:23px;margin-top:10px}.tx p+p{font-size:16px;margin-top:4px}
.st:before{background:linear-gradient(#0d0d10b0,#0d0d1000 20%,#0d0d1000 42%,#0d0d10e0 78%)}
main{padding-top:30px}.hd{display:block;padding:0 18px 20px}h1{font-size:33px;margin-bottom:18px}.fi{justify-items:stretch;gap:12px;margin:0 -10px}.fi div{gap:0}.fi button{font-size:18px;padding:8px 9px;min-height:44px}.fi [role=group]:last-child button{font-size:16.5px;padding:8px 5px}
ul{grid-template-columns:repeat(4,1fr);padding:0 8px;gap:5px}li button{height:132px}li b{font-size:15.5px;padding:28px 2px 8px}.no{padding:20px 18px}}
@media(min-width:701px){.mb{display:none}}
'''
h=items[0]
body=f'''<section class=st aria-live=polite><img class=bg src="{W}e/{h["s"]}_stage.webp" alt=""><header><a href="#"><img src="{logo}" alt="">Deutsche Deadlock Community</a><nav><a>Mitspieler</a><a aria-current=page>Helden</a><a>Builds</a><a>Patchnotes</a><a>Coaching</a><a>Streamer</a><a class=mb>Menü</a></nav></header>
<div class=who><img class=p src="{W}e/{h["s"]}_p.webp" alt=""><div class=tx><img class=nm src="{W}api/{h["s"]}_name.svg" alt="{esc(h["n"])}"><p class=ro></p><p class=ta></p></div></div></section>
<main><div class=hd><h1>Alle Deadlock Helden im Überblick</h1><div class=fi><div role=group aria-label=Rolle>{fb("r",roles,"Alle Rollen")}</div><div role=group aria-label=Schwierigkeit>{fb("d",difs,"Jede Schwierigkeit")}</div></div></div>
<ul>{"".join(li(x,i) for i,x in enumerate(items))}</ul><p class=no hidden>Kein Held passt zu dieser Auswahl.</p></main>'''
js='''const I=%s,q=(s,e=document)=>e.querySelector(s),Q=(s,e=document)=>[...e.querySelectorAll(s)];let r='',d='';
function show(i){const h=I[i];q('.bg').src=P.bg(h.s);q('.p').src=P.p(h.s);const n=q('.nm');n.src=P.n(h.s);n.alt=h.n;q('.ro').textContent=[h.r,h.d].filter(Boolean).join(', ')||'Neu dabei';q('.ta').textContent=h.t;Q('li button').forEach(b=>b.setAttribute('aria-pressed',b.dataset.i==i))}
const W0=q('.bg').getAttribute('src');const P={bg:s=>IMG[s+'b'],p:s=>IMG[s+'p'],n:s=>IMG[s+'n']};
Q('li button').forEach(b=>b.onclick=()=>{show(+b.dataset.i);scrollTo({top:0,behavior:matchMedia('(prefers-reduced-motion:reduce)').matches?'auto':'smooth'})});
function f(){let k=0;Q('li').forEach(l=>{const o=(!r||l.dataset.r==r)&&(!d||l.dataset.d==d);l.classList.toggle('off',!o);k+=o});q('.no').hidden=k>0;const c=q('li button[aria-pressed=true]').parentNode;if(k&&c.classList.contains('off'))show(+q('li:not(.off) button').dataset.i)}
Q('.fi button').forEach(b=>b.onclick=()=>{Q('button',b.parentNode).forEach(x=>x.setAttribute('aria-pressed',x==b));if('r'in b.dataset)r=b.dataset.r;else d=b.dataset.d;f()});
'''%json.dumps(items,ensure_ascii=False)
def build(out,start=0,after=""):
    n=items[start]["s"]
    im='{'+','.join(f'"{x["s"]}b":"{W}e/{x["s"]}_stage.webp","{x["s"]}p":"{W}e/{x["s"]}_p.webp","{x["s"]}n":"{W}api/{x["s"]}_name.svg"' for x in ([items[start],items[ix['Abrams']]] if out!="e.html" else items))+'}'
    b=body.replace(f'e/{h["s"]}_stage',f'e/{n}_stage').replace(f'e/{h["s"]}_p.webp" alt=""><div',f'e/{n}_p.webp" alt=""><div').replace(f'api/{h["s"]}_name',f'api/{n}_name')
    (B/out).write_text(f'<!doctype html><html lang=de><meta charset=utf-8><meta name=viewport content="width=device-width"><title>Alle Deadlock Helden im Überblick</title><style>{css}</style>{b}<script>const IMG={im};{js}show({start});{after}</script>')
ix={x["n"]:i for i,x in enumerate(items)}
build("e1.html",ix["Abrams"]);build("e2.html",ix["Infernus"],"q('[data-r=Tank]').click();")
build("e3.html",ix["Calico"]);build("e.html")
