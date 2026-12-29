from common import *
def screen(nm,text,ringed=False):
    h=by[nm];st=uri(ring(1440,900,.5),84,"JPEG") if ringed else uri(cover(nm,W,900,cy=.3),80)
    big=bust(nm,850,ol=0);n=name(h,700);col=h["col"]["style_hex"]
    s="";k=44;vw=W/22
    for i,x in enumerate(H):
        im=Image.open(B/f"api/{x['s']}_vert.webp").convert("RGBA").resize((104,173),Image.LANCZOS);on=x["n"]==nm
        s+=f'<a class="v{" on" if on else ""}" style="left:{(i%22)*(W+6)/22-9:.1f}px;top:{(i//22)*176}px;background:{x["col"]["style_hex"]}"><img src="{uri(im,80)}" alt="{esc(x["n"])}"></a>'
    return f'''<div class=sc><img class=bgi src="{st}" alt=""><div class=grain></div>{header()}<img class=bb src="{uri(big,90)}" alt="">
<div class=tx><img class=nm src="{uri(n,90)}" alt="{nm}"><p class=ro>{h["role"]} <i></i> {h["dif"]}</p><p class=ln>{text}</p><div class=bt><a class=pr>Held ansehen</a><a>Builds</a></div></div>
<div class=band>{s}</div></div>'''
css='''
.sc{position:relative;height:1040px;overflow:hidden;margin-bottom:0}.bgi{position:absolute;left:0;top:0;width:1440px;height:900px}
.bb{position:absolute;left:-30px;top:60px}.tx{position:absolute;z-index:8;left:660px;top:150px;width:720px}.nm{transform:rotate(-4deg);margin-bottom:34px;filter:drop-shadow(0 8px 0 #0009);width:660px;height:auto;max-height:260px;object-fit:contain;object-position:left}
.ro{font:42px/1 BC;display:flex;gap:16px;align-items:center;text-shadow:0 2px 0 #0009}.ro i{width:10px;height:10px;background:#f6e8ca;transform:rotate(45deg)}.ln{font:25px/1.45 Man;max-width:560px;margin:16px 0 26px;text-shadow:0 2px 6px #000}
.bt{display:flex;gap:14px}.bt a{font:28px/1 BC;padding:15px 26px 17px;background:#120d0c;color:#fff;clip-path:polygon(0 6%,50% 0,100% 5%,98% 95%,45% 100%,2% 92%)}
.bt .pr{background:#f6e8ca;color:#120d0c}.band{position:absolute;z-index:9;left:0;right:0;top:676px;height:380px;background:#120d0c;clip-path:polygon(0 18px,100% 0,100% 100%,0 100%);padding-top:14px}.v{position:absolute;margin-top:16px;width:63px;height:172px;overflow:hidden;transform:skewX(-7deg)}.v img{transform:skewX(7deg);margin-left:-21px}.v.on{outline:5px solid #f6e8ca;z-index:3;transform:skewX(-7deg) scale(1.12)}
'''
page("v-c.html",css,screen("Abrams","Brawler-Tank mit Lifesteal. Der klassische Pick für ganz vorne.",True)+screen("Infernus","Burn-Stacks und Catalyst. Perfekt für deine erste Carry-Erfahrung."))
