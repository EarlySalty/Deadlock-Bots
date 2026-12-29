from common import *
random.seed(11)
order=[h["n"] for h in H]
rows=[5,7,4,7,5,7,4,5];assert sum(rows)==44
y=640;out="";i=0;z=10
for ri,n in enumerate(rows):
    x0=8;span=W-22;ws=[random.uniform(.88,1.14) for _ in range(n)];s=sum(ws);x=x0;hmax=0
    for k in range(n):
        nm=order[i];i+=1;h=by[nm];w=span*ws[k]/s;pw=w*1.045;ph=pw*1.24;jy=random.uniform(-16,16);rot=random.uniform(-3.4,3.4);hmax=max(hmax,ph)
        iw=round(pw-18);b=cover(nm,iw,round(ph-18),flip=k%2);bu=cut(h,"gloat" if random.random()<.45 else "card",round(iw/.737));nmw=min(iw*.78,300);ni=name(h,round(nmw));
        if ni.height>ph*.2:ni.thumbnail((9999,round(ph*.2)))
        ro=h["role"] or "Neu";z+=1
        out+=f'<a class=po style="left:{x:.0f}px;top:{y+jy:.0f}px;width:{pw:.0f}px;height:{ph:.0f}px;transform:rotate({rot:.1f}deg);z-index:{z if k%2 else z+20}"><i class=pa style="clip-path:{cut_poly(i)}"></i><i class=in style="background-image:url({uri(b,70)})"></i><img class=bu src="{uri(bu,84)}" alt=""><i class=ft style="background:linear-gradient(#0000,{h["col"]["style_hex"]}00 1%,#0d0908ee 62%)"></i><img class=nm src="{uri(ni,86)}" alt="{esc(nm)}"><em>{ro}</em></a>'
        x+=w
    y+=hmax*.95
css=SCSS+f'''
.wall{{position:absolute;left:0;top:780px;width:100%;height:{y-700:.0f}px;background:#1a1413 url({uri(cover("Lash",1440,1600).convert("L").convert("RGB").point(lambda v:int(v*.32)),60)});background-size:1440px auto}}
.po{{position:absolute;filter:drop-shadow(0 10px 7px #000a)}}.po i{{position:absolute;display:block}}.pa{{inset:0;background:#e9d9b8 url({GR})}}.in{{inset:9px;background-size:cover}}.bu{{position:absolute;left:9px;bottom:9px;width:calc(100% - 18px);height:auto}}
.ft{{left:9px;right:9px;bottom:9px;height:52%}}.nm{{position:absolute;left:50%;bottom:62px;transform:translateX(-50%)}}.po em{{position:absolute;left:0;right:0;bottom:34px;text-align:center;font:normal 20px/1 BC;color:#f3e4c4}}
#p{{height:{y+30:.0f}px;position:relative;overflow:hidden}}'''
page("v-a.html",css,f'<div id=p>{scene()}<div class=wall></div>{out}</div>')
