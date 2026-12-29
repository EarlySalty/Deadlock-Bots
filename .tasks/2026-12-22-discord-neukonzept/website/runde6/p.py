import re,html,itertools
from PIL import Image
from lib import FONT,A,B
esc=html.escape;W=str(B)+"/"
logo=re.search(r'src="([^"]+)"',__import__("v").header()).group(1)
Image.open('p/station.png').crop((0,0,2560,1300)).save('p/station.webp',quality=86)
s=open('live-patch.html').read()
slug={k.lower():v["s"] for k,v in A.items()};slug["doorman"]=slug["the doorman"]
P=[]
for a in re.findall(r'<article class="patch-archive-card".*?</article>',s,re.S):
    d=re.search(r'patch-date">([^<]+)',a).group(1);u=re.search(r'href="([^"]+)',a).group(1)
    t=[(m[1],html.unescape(m[2]).strip()) for m in re.findall(r'<span>(<img[^>]*src="([^"]+)"[^>]*>)([^<]+)</span>',a)]
    P.append((d,u,t))
print(len(P),sum(bool(x[2]) for x in P))
from collections import Counter
num=lambda u:int(re.search(r'patch-(\d+)',u).group(1))
days={}
from functools import cmp_to_key
P=[y for _,g in itertools.groupby(P,key=lambda x:x[0]) for y in sorted(g,key=lambda x:-num(x[1]))]
for d,u,_ in P:days.setdefault(d,[]).append(num(u))
def lab(d,u):
    k=sorted(days[d]).index(num(u))+1
    return " ".join(d.split()[:2])+(f"<small>{k}. Patch</small>" if len(days[d])>1 and k>1 else "")
def link(d,u):return f'<a href="{u}" data-k="{esc(d)}"><span class=vh>Deadlock-Patch vom </span>{lab(d,u)}<span class=vh> {d.split()[-1]}</span></a>'
def row(d,u,t):
    he=[(n,slug[n.lower()]) for _,n in t if n.lower() in slug];it=[(i,n) for i,n in t if n.lower() not in slug]
    hs="".join(f'<li><img src="{W}e/{x}_strip.webp" width=280 height=380 alt=""><span>{esc(n)}</span></li>' for n,x in he)
    ii="".join(f'<li><img src="{i}" width=40 height=40 alt="">{esc(n)}</li>' for i,n in it)
    return f'<li class="row has">{link(d,u)}<div>{f"<ul class=he>{hs}</ul>" if hs else ""}{f"<ul class=it>{ii}</ul>" if ii else ""}</div></li>'
sec=""
for m,g in itertools.groupby(P,key=lambda x:x[0].split(" ",1)[1]):
    mo,ye=m.split();rs=""
    for has,q in itertools.groupby(g,key=lambda x:bool(x[2])):
        q=list(q)
        rs+="".join(row(*x) for x in q) if has else "".join(f'<li class="row few">{link(x[0],x[1])}</li>' for x in q)
    sec+=f'<section><h2>{mo} <small>{ye}</small></h2><ol>{rs}</ol></section>'
css=FONT+'''
*,*:before{box-sizing:border-box;margin:0}html{padding:0!important}body{background:#17161a;color:#f3ead6;font:18px/1.5 Man;overflow-x:hidden}
a{color:inherit;text-decoration:none}img{display:block}ul,ol{list-style:none;padding:0}:focus-visible{outline:3px solid #f3ead6;outline-offset:3px}
.st{position:relative;height:730px;isolation:isolate;overflow:hidden}
.st .bg{position:absolute;inset:0;width:100%;height:100%;object-fit:cover;object-position:50% 40%;z-index:-2}
.st:before{content:"";position:absolute;inset:0;z-index:-1;background:linear-gradient(#0d0c0cc0,#0d0c0c00 18%,#0d0c0c00 58%,#0d0c0cd9 88%)}
header{display:flex;justify-content:space-between;align-items:center;padding:18px 56px;font:21px BC;text-shadow:0 1px 3px #000,0 0 14px #000}header a{display:flex;gap:12px;align-items:center}header img{width:42px}nav{display:flex;gap:30px}
.tx{position:absolute;left:56px;right:56px;bottom:46px;display:flex;justify-content:space-between;align-items:flex-end;gap:40px}
h1{font:76px/.98 Sk;text-shadow:0 2px 0 #0d0c0c,0 0 30px #0d0c0c}.tx p{max-width:31em;text-shadow:0 1px 3px #0d0c0c,0 0 14px #0d0c0c;margin-top:14px}
.go{flex:none;font:26px BC;background:#b9401d;color:#fff6e4;padding:16px 26px 18px;clip-path:polygon(1.5% 6%,100% 0,98.5% 95%,0 100%)}.go:hover{background:#cf4c25}
main{background:#15171a;padding:58px 56px 90px}
.vh{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%);white-space:nowrap}
.hd{display:flex;align-items:center;gap:34px;margin-bottom:46px}.hd h2.a{font:50px/1 Sk;margin-right:auto}.bt{font:23px BC;padding:4px 0}.bt:hover{color:#ff8a5f}
.hd input{font:18px Man;width:320px;padding:13px 16px;border:2px solid #f3ead6;border-radius:0;background:#0d0e10;color:#f3ead6}.hd input::placeholder{color:#b9b4a8}
section{display:grid;grid-template-columns:262px 1fr;gap:0 40px;align-items:start}
section h2{font-weight:400;position:sticky;top:20px;background:#1f4a36;color:#f3ead6;font:36px/1 BC;text-transform:uppercase;white-space:nowrap;padding:17px 18px 18px;box-shadow:inset 0 0 0 4px #1f4a36,inset 0 0 0 7px #d8ccb0}section h2 small{font:22px BC;color:#d8ccb0}
ol{border-left:12px solid #d9532c;padding:6px 0 38px 38px}
.row{position:relative;padding-bottom:34px}.row:before{content:"";position:absolute;left:-59px;top:6px;width:30px;height:30px;border-radius:50%;background:#f3ead6;border:6px solid #15171a}
.row a{font:33px/1.25 BC;white-space:nowrap}.row a:hover{text-decoration:underline;text-underline-offset:6px;text-decoration-thickness:3px}
.has{display:grid;grid-template-columns:196px 1fr;gap:0 18px;align-items:start}
nav [aria-current]{box-shadow:0 5px 0 -1px #d9532c}.row a small{font:19px BC;color:#cfc8b8;display:block}.few a small{display:inline;margin-left:10px}.few{padding-bottom:16px}.few:has(+.has){padding-bottom:30px}.few:before{width:20px;height:20px;left:-54px;top:9px;border-width:4px}.few a{font-size:24px;line-height:1.5;color:#cfc8b8}
.he{display:grid;grid-template-columns:repeat(6,1fr);gap:7px}.he li{position:relative;height:160px;overflow:hidden;clip-path:polygon(0 3%,100% 0,100% 97%,0 100%)}.he li:nth-child(even){clip-path:polygon(0 0,100% 3%,100% 100%,0 97%)}
.he img{width:100%;height:100%;object-fit:cover}.he span{position:absolute;left:0;right:0;bottom:0;padding:32px 3px 11px;font:17px/1 BC;text-align:center;background:linear-gradient(#0000,#0c0b0ee6 66%)}
.it{display:grid;grid-template-columns:repeat(3,1fr);gap:12px 20px}.ar li.dim{opacity:.22;filter:grayscale(1)}.se{position:relative}.se button{position:absolute;right:0;top:0;width:48px;height:100%;font:26px/1 Man;color:#f3ead6;background:none;border:0;cursor:pointer}.se input::-webkit-search-cancel-button{display:none}.he+.it{margin-top:14px}.it li{display:flex;align-items:center;gap:10px;font:20px BC}
@media(max-width:700px){header{padding:14px 18px;font-size:19px}header img{width:36px}nav a:not(.mb){display:none}.st{height:660px}.st .bg{object-position:8% 50%}
.tx{left:18px;right:18px;bottom:26px;display:block}h1{font-size:46px}.tx p{font-size:16px;margin-top:8px}.go{display:inline-block;margin-top:18px;font-size:22px;padding:13px 20px 15px}
main{padding:40px 16px 56px}.hd{display:grid;grid-template-columns:1fr auto;gap:14px;margin-bottom:28px}.hd h2.a{font-size:29px;white-space:nowrap}.bt{font-size:19px;white-space:nowrap}.se{grid-column:1/3}.hd input{width:100%}
section{display:block}section h2{position:relative;font-size:28px;padding:12px 15px;display:inline-block}section h2 small{font-size:18px}
ol{border-left-width:9px;margin-left:10px;padding:30px 0 30px 26px}.row:before{left:-43px;top:3px;width:25px;height:25px;border-width:5px}.has{display:block}.row a{font-size:26px}
.few{padding-bottom:2px}.few:has(+.has){padding-bottom:16px}.row a small{display:inline;margin-left:10px}.few:before{left:-39px;top:12px;width:17px;height:17px}.few a{font-size:20px;line-height:44px}
.has>div{margin-top:10px}.he{display:grid;grid-template-columns:repeat(3,1fr);gap:5px}.he li{width:auto;height:136px}.he span{font-size:17px}.it{grid-template-columns:1fr 1fr;gap:10px 12px}.it li{font-size:17px;line-height:1.1}}
@media(min-width:701px){.mo{display:none}.mb{display:none}}
'''
tile='<svg xmlns="http://www.w3.org/2000/svg" width="132" height="132"><g fill="none" stroke="#10261b" stroke-width="2.4"><path d="M0 1h132M0 45h132M0 89h132M45 0v45M111 0v45M12 45v44M78 45v44M45 89v43M111 89v43"/></g><path d="M13.5 46.5h63v41h-63z" fill="#21452f"/><path d="M46.5 90.500h63v41h-63z" fill="#193526"/></svg>'
import urllib.parse
css=css.replace("TILE","data:image/svg+xml,"+urllib.parse.quote(tile))
body=f'''<section class=st style="display:block"><img class=bg src="{W}p/station.webp" alt=""><header><a href="#"><img src="{logo}" alt="">Deutsche Deadlock Community</a><nav><a>Mitspieler</a><a>Helden</a><a>Builds</a><a aria-current=page>Patchnotes</a><a>Coaching</a><a>Streamer</a><a class=mb>Menü</a></nav></header>
<div class=tx><div><h1>Neuer Patch. <br class=mo>Alles im Blick.</h1><p>Die vollständigen Patchnotes aus unserem Discord, mit den bekannten Emojis und bequem auf dem Handy lesbar.</p></div><a class=go href="{P[0][1]}">Aktuellen Patch lesen</a></div></section>
<main><div class=hd><h2 class=a>Patch-Archiv</h2><a class=bt href="https://deutsche-deadlock-community.de/patch/">Balance-Timeline →</a><div class=se><input type=search aria-label="Patches durchsuchen" placeholder="Datum, Held oder Item"><button type=button aria-label="Suche leeren" hidden>×</button></div></div><div class=ar>{sec}</div><p class=no hidden>Kein Patch gefunden. Such nach einem Datum, Helden oder Item.</p></main>'''
js='''const Q=(s,e=document)=>[...e.querySelectorAll(s)];document.querySelector('input').oninput=e=>{const v=e.target.value.trim().toLowerCase(),m=x=>(x.textContent+(x.dataset.k||'')).toLowerCase().includes(v);Q('.has').forEach(r=>r.style.display=m(r)?'':'none');Q('.few').forEach(r=>{Q('a',r).forEach(a=>a.style.display=m(a)?'':'none');r.style.display=Q('a',r).some(a=>!a.style.display)?'':'none'});let k=0;Q('.ar section').forEach(s=>{const o=Q('.row',s).some(r=>!r.style.display);s.style.display=o?'':'none';k+=o});document.querySelector('.no').hidden=k>0;Q('.has').forEach(r=>{const l=Q('div li',r),h=l.filter(x=>x.textContent.toLowerCase().includes(v));l.forEach(x=>x.classList.toggle('dim',!!v&&h.length>0&&!h.includes(x)))});document.querySelector('.se button').hidden=!v};document.querySelector('.se button').onclick=()=>{const i=document.querySelector('input');i.value='';i.dispatchEvent(new Event('input'));i.focus()};'''
open('p.html','w').write(f'<!doctype html><html lang=de><meta charset=utf-8><meta name=viewport content="width=device-width"><title>Patchnotes</title><style>{css}</style>{body}<script>{js}</script>')
t=open('p.html').read();open('p_search.html','w').write(t.replace('</script>',";{const i=document.querySelector('input');i.value='kelvin';i.dispatchEvent(new Event('input'))}</script>"))
