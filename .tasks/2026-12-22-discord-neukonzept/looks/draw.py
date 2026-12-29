import random, math, io, sys
import resvg_py
from PIL import Image
import numpy as np
W, H = 1100, 380
def tower(r, x, w, base, h, steps):
    p=[]; y=base; cw=w; cx=x+w/2; hs=[.62,.18,.12,.08] if steps==4 else [.72,.18,.10] if steps==3 else [.86,.14] if steps==2 else [1]
    rects=[]
    for f in hs:
        nh=h*f; rects.append((cx-cw/2,y-nh,cw,nh)); y-=nh; cw*=.66
    return rects, cx, y
def layer(r, base, n0, n1, w0, w1, h0, h1, col, edge, win, pw, hole=None):
    s=''; x=n0
    while x<n1:
        w=r.uniform(w0,w1); c=x+w/2
        h=r.uniform(h0,h1)*(1 if hole is None or abs(c-hole[0])>hole[1] else .45)
        st=r.choice([1,2,3,4]) if h>90 else r.choice([1,1,2]); rc,cx,top=tower(r,x,w,base,h,st)
        for (a,b,c_,d) in rc:
            s+=f'<rect x="{a:.1f}" y="{b:.1f}" width="{c_:.1f}" height="{d+1:.1f}" fill="{col}"/><path d="M{a:.1f} {b+.6:.1f}h{c_:.1f}" stroke="{edge}" stroke-width="1.3"/>'
            side=a+c_ if cx<820 else a
            s+=f'<path d="M{side:.1f} {b:.1f}v{d:.1f}" stroke="{edge}" stroke-width="1.5" opacity=".9"/>'
            if win:
                for i in range(1,int(c_/9)):
                    s+=f'<path d="M{a+i*9:.1f} {b+6:.1f}v{max(0,d-6):.1f}" stroke="{edge}" stroke-width=".5" opacity=".22"/>'
                    for j in range(int(d/11)):
                        if r.random()<pw: s+=f'<rect x="{a+i*9-6.4:.1f}" y="{b+9+j*11:.1f}" width="3.6" height="5.6" fill="{r.choice(["#f0b45a","#ffd58a","#d98f3c"])}" opacity="{r.uniform(.55,1):.2f}"/>'
        if st>=3: s+=f'<path d="M{cx:.1f} {top:.1f}v-{h*.13:.1f}" stroke="{edge}" stroke-width="2"/>'
        elif st==1 and win and r.random()<.7:
            tx=x+w*.5; s+=f'<g fill="{col}" stroke="{edge}" stroke-width="1"><path d="M{tx-9} {top-12}h18v-17h-18zM{tx-11} {top-29}l11-9 11 9z"/><path d="M{tx-7} {top}v-12M{tx+7} {top}v-12M{tx-7} {top}l14-12M{tx+7} {top}l-14-12" fill="none"/></g>'
        x+=w+r.uniform(-4,5)
    return s
def scene(w,h,seed,strip=False):
    r=random.Random(seed); cx=820 if not strip else 985; by=h+4
    rays=''.join(f'<path d="M{cx} {h+30}L{cx+1500*math.cos(a):.0f} {h+30-1500*math.sin(a):.0f}L{cx+1500*math.cos(a+.055):.0f} {h+30-1500*math.sin(a+.055):.0f}z" fill="#7be0b0" opacity=".075"/>' for a in [i*.11+.02 for i in range(29)])
    k=.34 if strip else 1
    s=f'''<svg xmlns="http://www.w3.org/2000/svg" width="{w*2}" height="{h*2}" viewBox="0 0 {w} {h}"><defs>
<linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#061a1c"/><stop offset="1" stop-color="#12433c"/></linearGradient>
<radialGradient id="g" gradientUnits="userSpaceOnUse" cx="{cx}" cy="{h}" r="{h*1.25}"><stop offset="0" stop-color="#b8ffd9" stop-opacity=".85"/><stop offset=".35" stop-color="#4fcf99" stop-opacity=".42"/><stop offset="1" stop-color="#1d6b58" stop-opacity="0"/></radialGradient>
<linearGradient id="b" x1="0" x2="1" y1="0" y2="0"><stop offset="0" stop-color="#8dffc8" stop-opacity="0"/><stop offset=".5" stop-color="#d5ffe8" stop-opacity=".8"/><stop offset="1" stop-color="#8dffc8" stop-opacity="0"/></linearGradient>
<linearGradient id="d" x1="0" x2="1" y1="0" y2="0"><stop offset="0" stop-color="#041314" stop-opacity=".86"/><stop offset=".42" stop-color="#041314" stop-opacity=".6"/><stop offset=".62" stop-color="#041314" stop-opacity="0"/></linearGradient>
<linearGradient id="br" x1="0" x2="0" y1="0" y2="1"><stop offset="0" stop-color="#f0cf8a"/><stop offset="1" stop-color="#8a6230"/></linearGradient>
<filter id="m" x="0" y="0" width="1" height="1"><feTurbulence type="fractalNoise" baseFrequency=".005 .02" numOctaves="4" seed="{seed}"/><feColorMatrix values="0 0 0 0 .55  0 0 0 0 .95  0 0 0 0 .76  1.9 0 0 0 -.78"/></filter>
<linearGradient id="mf" x1="0" x2="0" y1="0" y2="1"><stop offset=".45" stop-color="#000"/><stop offset=".85" stop-color="#fff"/></linearGradient><mask id="mm"><rect width="{w}" height="{h}" fill="url(#mf)"/></mask></defs>
<rect width="{w}" height="{h}" fill="url(#s)"/>{rays}<rect width="{w}" height="{h}" fill="url(#g)"/>'''
    if not strip: s+=f'<rect x="{cx-55}" y="0" width="110" height="{h}" fill="url(#b)"/>'
    s+=layer(r,by,-10,w,26*k+8,60*k+8,60*k,190*k,"#1a564c","#3f9a7f",False,0,(cx,70))
    s+=f'<g mask="url(#mm)"><rect width="{w}" height="{h}" filter="url(#m)" opacity=".5"/></g>'
    s+=layer(r,by,-10,w,44*k+8,88*k+8,70*k,290*k if not strip else 70,"#0d3a36","#4fb691",not strip,.10,(cx,95))
    s+=f'<g mask="url(#mm)"><rect width="{w}" height="{h}" filter="url(#m)" opacity=".38" transform="translate({w} 0) scale(-1 1)"/></g>'
    s+=f'<rect width="{w}" height="{h}" fill="url(#d)"/>'
    s+=layer(r,by,-10,w,60*k+10,120*k+10,26*k,92*k,"#041a1b","#2f8468",not strip,.16)
    i=9 if not strip else 6; q=26 if not strip else 12
    s+=f'<g fill="none" stroke="url(#br)" stroke-width="2.4"><path d="M{i+q} {i}H{w-i-q}v{q/2}h{q/2}v{q/2}h{q/2}V{h-i-q}h-{q/2}v{q/2}h-{q/2}v{q/2}H{i+q}v-{q/2}h-{q/2}v-{q/2}h-{q/2}V{i+q}h{q/2}v-{q/2}h{q/2}z"/></g>'
    if not strip: s+=f'<path d="M{i+q+8} {i+7}H{w-i-q-8}M{i+q+8} {h-i-7}H{w-i-q-8}" stroke="#c8a86b" stroke-width=".9" opacity=".7"/>'
    s+='</svg>'
    im=Image.open(io.BytesIO(bytes(resvg_py.svg_to_bytes(svg_string=s)))).convert("RGB")
    a=np.asarray(im,float); g=np.random.default_rng(1).normal(0,5,a.shape[:2])[...,None]
    return Image.fromarray((a+g).clip(0,255).astype("uint8"))
scene(1100,380,7).save("code/banner.png"); scene(1100,300,7).save("code/banner-300.png"); scene(1100,92,11,True).save("code/strip.png")
