from v import *
def cover(nm,w,h,flip=False,cy=.4):
    b=bg(by[nm],1700).convert("RGBA");base=Image.new("RGBA",b.size,tuple(int(c*.45) for c in rgb(by[nm]["col"]["style_hex"]))+(255,));base.alpha_composite(b)
    if flip:base=ImageOps.mirror(base)
    return ImageOps.fit(base.convert("RGB"),(w,h),Image.LANCZOS,centering=(.5,cy))
def bust(nm,ht,kind="card",ol=4,seed=0):
    r=random.Random(nm+str(seed));im=cut(by[nm],kind,ht);w,h=im.size
    from PIL import ImageDraw,ImageChops
    m=Image.new("L",(w,h),0);d=ImageDraw.Draw(m);a=r.uniform(.03,.09)*w;b=r.uniform(.03,.09)*w
    d.polygon([(0,0),(w,0),(w,h*.62),(w-b*.5,h*.8),(w-b*1.6,h),(a*1.7,h),(a*.6,h*.82),(0,h*.6)],fill=255)
    im.putalpha(ImageChops.multiply(im.getchannel("A"),m))
    if not ol:return im
    p=ol+2;big=Image.new("RGBA",(w+2*p,h+p),(0,0,0,0));big.paste(im,(p,p));al=big.getchannel("A").point(lambda v:255 if v>110 else 0).filter(ImageFilter.MaxFilter(ol*2+1)).filter(ImageFilter.GaussianBlur(1))
    out=Image.new("RGBA",big.size,(16,11,12,0));out.putalpha(al);out.alpha_composite(big);return out
def scene(h=810,title=True):
    big=bust("Abrams",760,ol=0)
    t='<h1><span>Alle Deadlock Helden</span><span>im Überblick</span></h1>' if title else ''
    return f'<div class=scene style="height:{h}px"><img class=rg src="{uri(ring(1440,810),84,"JPEG")}" alt=""><img class=ab src="{uri(big,90)}" alt="Abrams"><div class=grain></div>{header()}{t}</div>'
SCSS='''
.scene{position:relative;overflow:hidden}.rg{position:absolute;left:0;top:0;width:1440px;height:810px}
.ab{position:absolute;left:-46px;top:96px;height:760px}
h1{position:absolute;z-index:4;left:500px;top:250px;font:104px/.98 Sk;transform:rotate(-5deg);filter:url(#r)}h1 span{display:block;white-space:nowrap;font-size:82px;text-shadow:0 6px 0 #0b1220}h1 span+span{font-size:122px;margin-left:120px;margin-top:8px;color:#f0523a}
'''
