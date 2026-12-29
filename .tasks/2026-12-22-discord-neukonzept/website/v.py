from lib import *
import sys
W=1440
CREAM="#f6e8ca";INK="#120d0c"
R=collections.defaultdict(list)
for h in H:R[h["role"]].append(h["n"])
NEW=R[""] if "" in R else R[None]
def rgb(c):
    c=c.lstrip("#");return tuple(int(c[i:i+2],16) for i in (0,2,4))
def tear(seed,h=46,fill=INK,flip=False,w=W):
    r=random.Random(seed);pts=[];x=0;y=h*.5
    while x<w:
        y=min(h-6,max(6,y+r.uniform(-13,13)));pts.append((x,y));x+=r.uniform(5,30)
    pts.append((w,h*.5));d="M0 "+("0" if flip else str(h))+" "+" ".join(f"L{a:.0f} {b:.0f}" for a,b in pts)+f" L{w} "+("0" if flip else str(h))+"Z"
    return f'<svg class=tear viewBox="0 0 {w} {h}" preserveAspectRatio=none style="height:{h}px;{"top:-1px" if flip else "bottom:-1px"}"><path d="{d}" fill="{fill}"/></svg>'
def cut_poly(seed,j=2.2):
    r=random.Random(seed);p=[]
    for i in range(9):p.append((i*12.5,r.uniform(0,j)))
    for i in range(1,8):p.append((100-r.uniform(0,j*.6),i*12.5))
    for i in range(8,-1,-1):p.append((i*12.5,100-r.uniform(0,j)))
    for i in range(7,0,-1):p.append((r.uniform(0,j*.6),i*12.5))
    return "polygon("+",".join(f"{a:.1f}% {b:.1f}%" for a,b in p)+")"
def header():
    return f'<header><a class=lg><img src="{logo}" alt=""><b>Deutsche Deadlock Community</b></a><nav><a>Mitspieler</a><a>Helden</a><a>Builds</a><a>Patchnotes</a><a>Coaching</a><a>Streamer</a></nav></header>'
CSS=BASE+f'''
body{{width:{W}px;background:{INK};color:{CREAM};position:relative}}
.grain{{position:absolute;inset:0;background:url({GR});opacity:.3;mix-blend-mode:overlay;pointer-events:none}}
header{{position:absolute;z-index:20;left:0;right:0;top:0;padding:16px 40px 34px;display:flex;align-items:center;font:24px BC;background:linear-gradient(#0b0f18f2 45%,#0b0f1800)}}
.lg{{display:flex;gap:12px;align-items:center}}.lg img{{width:46px}}.lg b{{font-weight:400}}nav{{display:flex;gap:32px;margin-left:auto}}
.tear{{position:absolute;left:0;width:100%;z-index:6;display:block}}
'''
def page(out,css,body):
    p=f'<!doctype html><html lang=de><meta charset=utf-8><title>Helden</title><style>{CSS}{css}</style>{ROUGH}{body}'
    (B/out).write_text(p);print(out,len(p))
