import pathlib, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont, ImageChops
B = pathlib.Path(__file__).parent
R = pathlib.Path("/home/nathanael/repos/Deadlock-Bots/.claude/worktrees/discord-neukonzept/assets")
OUT = B / "out"; OUT.mkdir(exist_ok=True)
P = {
 "ring": dict(cy=.62, font="Limelight-Regular.ttf", small="Federo-Regular.ttf", top=(250,238,210), bot=(204,168,112), sh=(4,6,14), glow=None, logo=(228,204,152), ic=(246,226,184), disc=((40,54,82),(14,20,36)), ring=(168,54,48)),
 "bar": dict(font="Federo-Regular.ttf", small="Federo-Regular.ttf", top=(255,230,170), bot=(214,152,70), sh=(0,12,16), glow=None, logo=(228,204,152), ic=(255,222,156), disc=((20,72,78),(6,28,34)), ring=(204,156,82)),
 "code": dict(font="Federo-Regular.ttf", small="Federo-Regular.ttf", top=(252,232,184), bot=(204,156,86), sh=(0,14,12), glow=None, logo=(228,204,152), ic=(250,226,172), disc=((20,74,62),(6,30,28)), ring=(200,158,90)),
 "ubahn": dict(font="Federo-Regular.ttf", small="Federo-Regular.ttf", top=(250,228,176), bot=(206,154,82), sh=(0,14,10), glow=None, logo=(228,204,152), ic=(250,226,172), disc=((24,74,56),(8,30,24)), ring=(190,146,80)),
 "laden": dict(font="Cinzel.ttf", small="Cinzel.ttf", top=(252,226,166), bot=(204,142,62), sh=(16,7,0), glow=None, logo=(228,204,152), ic=(150,232,178), disc=((74,46,24),(32,18,8)), ring=(200,152,82)),
 "abend": dict(font="Limelight-Regular.ttf", small="Federo-Regular.ttf", top=(255,222,170), bot=(232,122,52), sh=(2,12,16), glow=None, logo=(240,208,152), ic=(255,206,146), disc=((24,62,68),(8,26,32)), ring=(214,112,50)),
 "geist": dict(font="Metamorphous-Regular.ttf", small="Metamorphous-Regular.ttf", top=(236,255,238), bot=(128,214,176), sh=(0,18,18), glow=(60,220,160), logo=(190,240,212), ic=(172,240,206), disc=((18,58,56),(7,26,28)), ring=(176,142,84)),
 "rot": dict(font="Limelight-Regular.ttf", small="PoiretOne-Regular.ttf", top=(255,232,178), bot=(196,136,62), sh=(20,2,4), glow=None, logo=(240,206,146), ic=(255,220,158), disc=((122,22,30),(52,6,12)), ring=(212,160,84)),
 "plakat": dict(font="Ranchers-Regular.ttf", small="BebasNeue-Regular.ttf", top=(24,20,18), bot=(24,20,18), sh=None, glow=None, logo=(24,20,18), ic=(28,22,18), disc=((222,190,140),(206,170,118)), ring=(186,58,28)),
}
def cover(path, w, h, cy=.5):
    im = Image.open(path).convert("RGB")
    s = max(w/im.width, h/im.height)
    im = im.resize((round(im.width*s), round(im.height*s)), Image.LANCZOS)
    x = (im.width-w)//2; y = round((im.height-h)*cy)
    return im.crop((x, y, x+w, y+h)).convert("RGBA")
def mask_text(size, xy, text, font, sp, anchor="ls"):
    m = Image.new("L", size, 0); d = ImageDraw.Draw(m); x, y = xy
    for ch in text:
        d.text((x, y), ch, font=font, fill=255, anchor=anchor); x += font.getlength(ch)+sp
    return m, x-sp
def fit(path, text, w, size, sp):
    while True:
        f = ImageFont.truetype(str(B/"fonts"/path), size)
        if sum(f.getlength(c)+sp for c in text)-sp <= w: return f
        size -= 2
def lay(im, m, p, key="top"):
    bb = m.getbbox()
    if p["glow"]:
        g = Image.new("RGBA", im.size, p["glow"]+(0,)); g.putalpha(m.filter(ImageFilter.GaussianBlur(14)).point(lambda v: int(v*.75))); im.alpha_composite(g)
    if p["sh"]:
        s = Image.new("RGBA", im.size, p["sh"]+(0,)); s.putalpha(ImageChops.offset(m,2,5).filter(ImageFilter.GaussianBlur(4))); im.alpha_composite(s)
    t = np.clip((np.arange(im.height)-bb[1])/max(1,bb[3]-bb[1]),0,1)[:,None]
    col = np.array(p["top"])*(1-t)+np.array(p["bot"])*t
    f = Image.fromarray(np.repeat(col[:,None,:],im.width,1).astype("uint8"),"RGB").convert("RGBA"); f.putalpha(m)
    if p["sh"] is None:
        r = Image.new("RGBA", im.size, (186,58,28,0)); r.putalpha(ImageChops.offset(m,5,5)); im.alpha_composite(r)
    im.alpha_composite(f)
def rounded(im, r=18):
    m = Image.new("L", im.size, 0); ImageDraw.Draw(m).rounded_rectangle((0,0,im.width-1,im.height-1), r, fill=255); im.putalpha(m); return im
def logo(size, col, alpha=1.):
    l = Image.open(B.parent/"banner/art/logo-cut.png").convert("RGBA"); a = l.getchannel("A"); l = Image.new("RGBA", l.size, col+(0,)); l.putalpha(a.point(lambda v:int(v*alpha)))
    l = l.crop(a.getbbox()); l.thumbnail((size,size), Image.LANCZOS); return l
def hero(k, small, big, name, h=380):
    p = P[k]; im = cover(B/k/("banner2.png" if k=="rot" else "banner-300.png" if k=="code" and h==300 else "banner.png"), 1100, h)
    f = fit(p["font"], big, 450 if k=="rot" else 490, 80 if k=="geist" else 104, 3); fs = fit(p["small"], small, 560, 36 if k!="plakat" else 46, 7)
    cap = -f.getbbox("H",anchor="ls")[1]; ty = (h//2-34, h//2+72) if k!="geist" else (round(h/2-(cap+62)/2+26), round(h/2+(cap+62)/2))
    m1,_ = mask_text(im.size,(62,ty[0]),small,fs,7); m2,_ = mask_text(im.size,(58,ty[1]),big,f,3)
    lay(im,m1,p); lay(im,m2,p)
    if k != "plakat":
        l = logo(168 if k=="rot" else 190, p["logo"]); cx, cy = (833, 165 if h==380 else 125) if k=="rot" else (820, h//2-20)
        m = Image.new("L", im.size, 0); m.paste(l.getchannel("A"), (cx-l.width//2, cy-l.height//2))
        if k in ("ring","bar"):
            q = Image.new("L", im.size, 0); ImageDraw.Draw(q).ellipse((cx-95,cy-95,cx+95,cy+95), fill=185); v = Image.new("RGBA", im.size, p["sh"]+(0,)); v.putalpha(q.filter(ImageFilter.GaussianBlur(42))); im.alpha_composite(v)
        d = Image.new("RGBA", im.size, (0,24,22,0) if k=="geist" else (20,2,4,0)); d.putalpha(m.filter(ImageFilter.GaussianBlur(9)).point(lambda v:min(255,int(v*1.5)))); im.alpha_composite(d)
        c = Image.new("RGBA", im.size, ((228,204,152) if k=="geist" else p["logo"])+(0,)); c.putalpha(m); im.alpha_composite(c)
    rounded(im).save(OUT/f"{k}-{name}.png")
def strip(k, text, name, h=92):
    p = P[k]; im = cover(B/k/"strip.png", 1100, h, p.get("cy",.5))
    f = fit(p["font"], text, 800, 46, 3); m,_ = mask_text(im.size,(34,h//2),text,f,3,"lm")
    lay(im,m,p); rounded(im,14).save(OUT/f"{k}-s-{name}.png")
def coin(k, src, name, n=160):
    p = P[k]; S = n*3; im = Image.new("RGBA",(S,S),(0,0,0,0))
    yy,xx = np.mgrid[0:S,0:S]; d = np.clip(np.hypot(xx-S*.42,yy-S*.36)/(S*.62),0,1)[...,None]
    c = np.array(p["disc"][0])*(1-d)+np.array(p["disc"][1])*d
    m = Image.new("L",(S,S),0); ImageDraw.Draw(m).ellipse((6,6,S-7,S-7),fill=255)
    f = Image.fromarray(c.astype("uint8"),"RGB").convert("RGBA"); f.putalpha(m); im.alpha_composite(f)
    dr = ImageDraw.Draw(im); dr.ellipse((8,8,S-9,S-9),outline=p["ring"]+(255,),width=int(S*.055)); dr.ellipse((S*.1,S*.1,S*.9,S*.9),outline=tuple(int(v*.55) for v in p["ring"])+(255,),width=int(S*.012))
    im = im.resize((n,n),Image.LANCZOS)
    a = Image.open(src).convert("RGBA").getchannel("A").resize((int(n*.56),)*2,Image.LANCZOS)
    g = Image.new("RGBA",a.size,p["ic"]+(0,)); g.putalpha(a); im.alpha_composite(g,((n-a.width)//2,)*2)
    im.save(OUT/f"{k}-i-{name}.png")
for k in (sys.argv[1:] or P) if __name__=="__main__" else []:
    hero(k,"SPRACHKANAL","VERWALTEN","lane"); hero(k,"DEADLOCK","COACHING","coach",300)
    for t,n in (("KANAL","kanal"),("OWNER","owner"),("MODERATION","mod"),("MITSPIELER","lfg")): strip(k,t,n)
    for n in ("rename","limit","mode","crown","kick","ban","unban","ranked"): coin(k,R/f"router-emojis/dl_{n}.png",n)
    coin(k,R/"lfg-tag-emojis/dl_lfg_sucht.png","sucht")
    print(k,"ok")
