from common import *
import sys
def build(out,w,sel):
    m=w<600;h=by[sel];G="#0c1420";hh=620 if m else 800
    base=ring(1440,810)
    if sel!="Abrams":
        c=rgb(h["col"]["style_hex"]);base=Image.new("RGB",(1440,810),tuple(int(v*.62) for v in c))
    if m:base=ImageOps.fit(base,(780,1240),Image.LANCZOS,centering=(.72,.5))
    big=cut(h,"card",430 if m else 740);n=name(h,300 if m else 560)
    cols=3 if m else 7;tiles=""
    for x in H:
        im=cut(x,"card",190 if m else 236)
        tiles+=f'<li{" class=on" if x["n"]==sel else ""}><img src="{uri(im,82)}" alt=""><b>{esc(x["n"])}</b></li>'
    head=f'<header><a class=lg><img src="{logo}" alt=""><b>Deutsche Deadlock Community</b></a><nav>{"<a>Menü</a>" if m else "<a>Mitspieler</a><a>Helden</a><a>Builds</a><a>Patchnotes</a><a>Coaching</a><a>Streamer</a>"}</nav></header>'
    text={"Abrams":"Brawler-Tank mit Lifesteal. Der klassische Pick für ganz vorne.","Infernus":"Burn-Stacks und Catalyst. Perfekt für deine erste Carry-Erfahrung."}[sel]
    css=f'''body{{width:{w}px;background:{G}}}header{{background:none;padding:{"14px 18px" if m else "20px 64px"};font-size:{19 if m else 22}px}}.lg img{{width:{36 if m else 44}px}}
.top{{position:relative;height:{hh}px;overflow:hidden}}.bk{{position:absolute;inset:0;width:100%;height:100%;object-fit:cover}}.top:after{{content:"";position:absolute;inset:0;background:linear-gradient({G}e6,#0000 24%,#0000 56%,{G}){"" if m else f",radial-gradient(ellipse 420px 210px at 1010px 500px,{G}d9,{G}99 55%,#0000)" if sel=="Abrams" else ""}}}
.bb{{position:absolute;z-index:1;{"left:-34px;top:76px" if m else "left:-6px;top:92px"};-webkit-mask-image:linear-gradient(#000 62%,#0000 96%);mask-image:linear-gradient(#000 62%,#0000 96%)}}.top:after{{z-index:2}}
.tx{{position:absolute;z-index:3;{"left:20px;right:20px;bottom:22px" if m else "left:760px;top:300px;width:560px"}}}.nm{{width:{230 if m else 500}px;height:auto}}
.tx p{{font:{24 if m else 30}px/1.2 BC;margin-top:{16 if m else 26}px}}.tx p+p{{font:{16 if m else 20}px/1.5 Man;margin-top:8px;color:#d5d2c9}}
.fl+.fl{{margin-top:{-18 if m else -34}px;font-size:{17 if m else 20}px}}main{{padding:{"26px 18px 50px" if m else "50px 64px 90px"}}}h1{{position:static;transform:none;filter:none;font:{30 if m else 46}px/1.15 Sk}}h1 span{{display:inline;font-size:inherit}}
.fl{{display:flex;flex-wrap:wrap;gap:{"4px 18px" if m else "0 30px"};font:{19 if m else 23}px BC;color:#aeb3ba;margin:{12 if m else 16}px 0 {26 if m else 46}px}}.fl b{{color:{CREAM};font-weight:400;border-bottom:3px solid #e2503b}}
ol{{list-style:none;padding:0;display:grid;grid-template-columns:repeat({cols},1fr);gap:{"26px 10px" if m else "48px 24px"}}}li{{text-align:center;min-width:0}}li img{{height:{118 if m else 172}px;width:auto;margin:0 auto;-webkit-mask-image:linear-gradient(#000 66%,#0000 98%);mask-image:linear-gradient(#000 66%,#0000 98%)}}
li b{{display:block;font:{18 if m else 23}px/1.1 BC;color:#e9e2d3;margin-top:4px}}li.on b{{color:#ff6a50}}'''
    fl="<b>Alle</b>"+"".join(f"<span>{t}</span>" for t in ["Carry","Mage","Skirmisher","Initiator","Tank","Defender","Support"])
    page(out,css,f'<div class=top><img class=bk src="{uri(base,82,"JPEG")}" alt=""><img class=bb src="{uri(big,88)}" alt="">{head}<div class=tx><img class=nm src="{uri(n,88)}" alt="{sel}"><p>{h["role"]}, {h["dif"]}</p><p>{text}</p></div></div><main><h1>Alle Deadlock Helden im Überblick</h1><div class=fl>{fl}</div><div class=fl><b>Jede Schwierigkeit</b><span>Einsteiger</span><span>Fortgeschritten</span><span>Schwer</span></div><ol>{tiles}</ol></main>')
for a in (("d1.html",1440,"Abrams"),("d2.html",1440,"Infernus"),("dm.html",390,"Abrams")):build(*a)
