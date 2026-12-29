from common import *
random.seed(5)
def crowd(front,back,ph,x0=0,span=W,lift=.5,bph=None):
    out="";bph=bph or ph
    for names,l,z,hh in((back,lift,1,bph),(front,0,20,ph)):
        n=len(names)
        if not n:continue
        cell=span/max(len(front),1)
        for i,nm in enumerate(names):
            k=hh*random.uniform(.95,1.06);im=bust(nm,round(k),"card");cx=x0+(cell*(i+.5) if z==20 else span/2+(i-(n-1)/2)*cell)
            b=l*ph+(random.uniform(-14,0) if z==20 else random.uniform(-16,16))
            ni=name(by[nm],round(min(190,cell*.56)));ni.thumbnail((999,64));zz=z+(i%2)*2
            out+=f'<img class=p src="{uri(im,84)}" alt="" style="left:{cx-im.width/2:.0f}px;bottom:{b:.0f}px;z-index:{zz}">'
            tb=(26 if z==20 else l*ph+hh*.13)+(i%2)*12
            out+=f'<b class=tag style="left:{cx:.0f}px;bottom:{tb:.0f}px;z-index:{(38 if z==1 else zz+5)};transform:translateX(-50%) rotate({random.uniform(-4,4):.1f}deg)"><img src="{uri(ni,86)}" alt="{esc(nm)}"></b>'
    return out
def sp(names):
    b=len(names)//2;return names[b:],names[:b]
def stage(i,title,sub,names,lead,hh,ph,side,rot,flip=False,lift=.5):
    f,b=sp(names) if len(names)>5 else (names,[])
    return f'<section class=st style="height:{hh}px"><img class=bgi src="{uri(cover(lead,W,hh,flip,.35),76)}" alt="">{tear(i*7+1,54,INK,True)}<div class="h {side}" style="transform:rotate({rot}deg)"><h2>{title}</h2><p>{sub}</p></div>{crowd(f,b,ph,lift=lift)}<div class=grain></div></section>'
def trio():
    d=[("Tank",["Abrams"],0,380,"Abrams"),("Defender",R["Defender"],350,770,"Warden"),("Support",["Ivy"],1090,370,"Ivy")];o=""
    for i,(t,n,x,w,l) in enumerate(d):
        s=70;L=x-(s if i else 0);pl=f"polygon({s if i else 0}px 0,100% 0,calc(100% - {s if i<2 else 0}px) 100%,0 100%)"
        o+=f'<div class=pan style="left:{L}px;width:{w+s}px;clip-path:{pl}"><img class=bgi src="{uri(cover(l,w+s,660),76)}" alt=""></div><h2 class=sm style="left:{x+(60 if i==0 else 70)}px">{t}</h2>'+crowd(n,[],430 if i!=1 else 400,x-(0 if i else 10),w)
    return f'<section class=st style="height:660px">{o}{tear(91,54,INK,True)}<div class=grain></div></section>'
S=[stage(1,"Carry","Holen am Ende die Kills.",R["Carry"],"Infernus",950,460,"left",-5,lift=.46),
 stage(2,"Mage","Machen Schaden über Spirit.",R["Mage"],"Celeste",950,460,"right",4,lift=.46),
 stage(3,"Skirmisher","Rein, treffen, wieder raus.",R["Skirmisher"],"Shiv",950,460,"left",-3,lift=.46),
 stage(4,"Initiator","Fangen den Kampf an.",R["Initiator"],"Viscous",720,440,"right",3),
 trio(),
 stage(6,"Neu im Ring","Noch ohne feste Rolle.",NEW,"Baba",900,500,"left",-4,lift=.46)]
strip="".join(f"<li>{t}</li>" for t in ["Carry","Mage","Skirmisher","Initiator","Tank","Defender","Support"])
css=SCSS+'''
.strips{position:absolute;z-index:7;left:600px;top:690px;display:flex;transform:rotate(-2deg)}.strips li{background:#f1e2c3;color:#17110e;font:28px/1 BC;padding:12px 18px 14px;clip-path:polygon(0 8%,30% 0,100% 6%,98% 60%,100% 96%,55% 100%,1% 93%)}.strips li:nth-child(even){transform:translateY(8px) rotate(2deg);background:#d9432f;color:#fff3dc}
.st{position:relative;overflow:hidden;background:#120d0c}.bgi{position:absolute;inset:0;width:100%;height:100%}.pan{position:absolute;top:0;bottom:0}
.h{position:absolute;z-index:40;top:78px}.h.left{left:56px}.h.right{right:56px;text-align:right}
h2{font:150px/.9 Sk;filter:url(#r);text-shadow:0 7px 0 #120d0c}h2.sm{position:absolute;z-index:40;top:74px;font-size:92px;transform:rotate(-4deg)}.h p{font:32px/1.2 BC;background:#120d0c;display:inline-block;padding:5px 16px 8px;margin-top:12px}
.p{position:absolute;filter:drop-shadow(8px 4px 0 #0006)}.tag{position:absolute;padding:8px 13px;background:#120d0c;clip-path:polygon(0 10%,45% 0,100% 7%,97% 92%,50% 100%,3% 90%)}
.st .grain{z-index:30}.tear{z-index:45}'''
top=f'<div style="position:relative">{scene()}<ul class=strips>{strip}</ul></div>'
page("v-b.html",css,top+"".join(S))
