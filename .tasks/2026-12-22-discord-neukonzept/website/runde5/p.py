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
def row(d,u,t,big=False):
    he=[(n,slug[n.lower()]) for _,n in t if n.lower() in slug];it=[(i,n) for i,n in t if n.lower() not in slug]
    day=d.split()[0]
    hs="".join(f'<li><img src="{W}e/{x}_strip.webp" width=280 height=380 alt=""><span>{esc(n)}</span></li>' for n,x in he)
    ii="".join(f'<li><img src="{i}" width=34 height=34 alt="">{esc(n)}</li>' for i,n in it)
    return f'<li class="row{" has" if t else ""}"><a href="{u}"><span class=tt>Deadlock-Patch vom {esc(d)}</span></a>{f"<ul class=he>{hs}</ul>" if hs else ""}{f"<ul class=it>{ii}</ul>" if ii else ""}</li>'
sec=""
for m,g in itertools.groupby(P,key=lambda x:x[0].split(" ",1)[1]):
    mo,ye=m.split();sec+=f'<section><h2><span>{mo}</span> <small>{ye}</small></h2><ol>{"".join(row(*x) for x in g)}</ol></section>'
css=FONT+'''
*,*:before{box-sizing:border-box;margin:0}html{padding:0!important}body{background:#17161a;color:#f3ead6;font:18px/1.5 Man;overflow-x:hidden}
a{color:inherit;text-decoration:none}img{display:block}ul,ol{list-style:none;padding:0}:focus-visible{outline:3px solid #f0c93a;outline-offset:3px}
.st{position:relative;height:730px;isolation:isolate;overflow:hidden}
.st .bg{position:absolute;inset:0;width:100%;height:100%;object-fit:cover;object-position:50% 40%;z-index:-2}
.st:before{content:"";position:absolute;inset:0;z-index:-1;background:linear-gradient(#0d0c0cc0,#0d0c0c00 18%,#0d0c0c00 58%,#0d0c0cd9 88%)}
header{display:flex;justify-content:space-between;align-items:center;padding:18px 56px;font:21px BC;text-shadow:0 1px 3px #000,0 0 14px #000}header a{display:flex;gap:12px;align-items:center}header img{width:42px}nav{display:flex;gap:30px}
.tx{position:absolute;left:56px;right:56px;bottom:46px;display:flex;justify-content:space-between;align-items:flex-end;gap:40px}
h1{font:76px/.98 Sk;text-shadow:0 2px 0 #0d0c0c,0 0 30px #0d0c0c}.tx p{max-width:31em;text-shadow:0 1px 3px #0d0c0c,0 0 14px #0d0c0c;margin-top:14px}
.go{flex:none;font:26px BC;background:#f0c93a;color:#17161a;padding:16px 26px 18px;clip-path:polygon(1.5% 6%,100% 0,98.5% 95%,0 100%)}.go:hover{background:#ffdf62}
main{background:#1c3b2b url("TILE") 0 0/132px;border-top:14px solid #d9b62f;box-shadow:inset 0 10px 0 #efe6cf,inset 0 16px 0 #12271c;padding:64px 56px 90px}
.hd{display:flex;justify-content:space-between;align-items:center;gap:30px;margin-bottom:44px}.hd h2.a{font:46px/1 Sk;}.hd span{font:22px BC;color:#d8dccb}
.hd input{font:18px Man;width:340px;padding:13px 16px;border:2px solid #f3ead6;border-radius:0;background:#12271c;color:#f3ead6}.hd input::placeholder{color:#b9c6b4}
section{display:grid;grid-template-columns:262px 1fr;gap:0 40px;align-items:start}
section h2{font-weight:400;position:sticky;top:20px;background:#f3ead6;color:#17352a;font:36px/1 BC;text-transform:uppercase;white-space:nowrap;padding:16px 16px 17px;box-shadow:inset 0 0 0 4px #f3ead6,inset 0 0 0 7px #17352a;margin-top:6px}section h2 small{font:22px BC}
ol{border-left:12px solid #f0c93a;padding:6px 0 40px 38px}
.row{position:relative;padding:0 0 20px}.row:before{content:"";position:absolute;left:-59px;top:4px;width:30px;height:30px;border-radius:50%;background:#f3ead6;border:6px solid #17161a}
.row.has{display:grid;grid-template-columns:404px 1fr;gap:0 16px;align-items:start}.row.has>a{grid-row:1/3}.tt{white-space:nowrap;font:27px/1.4 BC}.row>a:hover .tt{text-decoration:underline;text-underline-offset:5px;text-decoration-thickness:2px}
.has{padding-bottom:34px}.he{display:flex;flex-wrap:wrap;gap:6px;margin:0}.he li{position:relative;width:80px;height:109px;overflow:hidden;clip-path:polygon(0 3%,100% 0,100% 97%,0 100%)}.he li:nth-child(even){clip-path:polygon(0 0,100% 3%,100% 100%,0 97%)}
.he img{width:100%;height:100%;object-fit:cover}.he span{position:absolute;left:0;right:0;bottom:0;padding:28px 2px 9px;font:15px/1 BC;text-align:center;background:linear-gradient(#0000,#0c0b0ee6 66%)}
.it{display:flex;flex-wrap:wrap;gap:10px 24px;margin:5px 0 0}.he+.it{margin-top:14px}.it li{display:flex;align-items:center;gap:9px;font:19px BC}
@media(max-width:700px){header{padding:14px 18px;font-size:19px}header img{width:36px}nav a:not(.mb){display:none}.st{height:660px}.st .bg{object-position:8% 50%}
.tx{left:18px;right:18px;bottom:26px;display:block}h1{font-size:46px}.tx p{font-size:16px;margin-top:8px}.go{display:inline-block;margin-top:18px;font-size:22px;padding:13px 20px 15px}
main{padding:44px 16px 60px}.hd{display:grid;gap:10px;margin-bottom:26px}.hd h2.a{font-size:35px}.hd input{width:100%;margin-top:6px}
section{display:block}section h2{position:relative;font-size:30px;padding:12px 14px;display:inline-block;margin:0}section h2 small{font-size:18px}
ol{border-left-width:9px;margin-left:10px;padding:22px 0 34px 26px}.row:before{left:-43px;top:2px;width:25px;height:25px;border-width:5px}.row.has{display:block}.tt{font-size:21px}
.he,.it{margin-top:10px}.he{gap:4px}.he li{width:calc((100% - 16px)/5);height:92px}.he span{font-size:13px;padding-left:0;padding-right:0}.it{gap:8px 16px}.it li{font-size:17px}}
@media(min-width:701px){.mo{display:none}.mb{display:none}}
'''
tile='<svg xmlns="http://www.w3.org/2000/svg" width="132" height="132"><g fill="none" stroke="#10261b" stroke-width="2.4"><path d="M0 1h132M0 45h132M0 89h132M45 0v45M111 0v45M12 45v44M78 45v44M45 89v43M111 89v43"/></g><path d="M13.5 46.5h63v41h-63z" fill="#21452f"/><path d="M46.5 90.500h63v41h-63z" fill="#193526"/></svg>'
import urllib.parse
css=css.replace("TILE","data:image/svg+xml,"+urllib.parse.quote(tile))
body=f'''<section class=st style="display:block"><img class=bg src="{W}p/station.webp" alt=""><header><a href="#"><img src="{logo}" alt="">Deutsche Deadlock Community</a><nav><a>Mitspieler</a><a>Helden</a><a>Builds</a><a>Patchnotes</a><a>Coaching</a><a>Streamer</a><a class=mb>Menü</a></nav></header>
<div class=tx><div><h1>Neuer Patch. <br class=mo>Alles im Blick.</h1><p>Die vollständigen Patchnotes aus unserem Discord, mit den bekannten Emojis und bequem auf dem Handy lesbar.</p></div><a class=go href="{P[0][1]}">Aktuellen Patch lesen</a></div></section>
<main><div class=hd><h2 class=a>Patch-Archiv</h2><span>{len(P)} veröffentlichte Patches</span><input type=search aria-label="Patches durchsuchen" placeholder="Datum, Held oder Item"></div><div class=ar>{sec}</div></main>'''
js='''const Q=(s,e=document)=>[...e.querySelectorAll(s)];document.querySelector('input').oninput=e=>{const v=e.target.value.toLowerCase();Q('.row').forEach(r=>r.hidden=!r.textContent.toLowerCase().includes(v));Q('.ar section').forEach(s=>s.style.display=Q('.row:not([hidden])',s).length?'':'none')}'''
open('p.html','w').write(f'<!doctype html><html lang=de><meta charset=utf-8><meta name=viewport content="width=device-width"><title>Patchnotes</title><style>{css}</style>{body}<script>{js}</script>')
