import json,html,io,base64,random,pathlib,collections
from PIL import Image,ImageOps,ImageFilter,ImageEnhance
B=pathlib.Path(__file__).resolve().parent;E=B.parent/"embed";FD="/home/nathanael/repos/Website/dl-brand/fonts/"
b64=lambda p:base64.b64encode(open(p,"rb").read()).decode()
esc=html.escape
def uri(im,q=80,fmt="WEBP"):
    o=io.BytesIO();im.save(o,fmt,quality=q);return f"data:image/{fmt.lower()};base64,"+base64.b64encode(o.getvalue()).decode()
face=lambda n,p,f="ttf":f"@font-face{{font-family:'{n}';src:url(data:font/{f};base64,{b64(p)})}}"
FONT=face("Sk",FD+"skranji-bold.ttf")+face("BC",FD+"barlow-condensed-bold.ttf")+face("Man",B/"manrope-latin.woff2","woff2")
A=json.load(open(B/"api.json"));H=json.load(open(B/"heroes.json"))
for h in H:h.update(A[h["n"]])
by={h["n"]:h for h in H}
def cut(h,kind="card",ht=300):
    im=Image.open(B/f"api/{h['s']}_{kind}.webp").convert("RGBA");k=ht/im.height;return im.resize((round(im.width*k),ht),Image.LANCZOS)
def bg(h,w=900):
    im=Image.open(B/f"api/{h['s']}_bg.webp").convert("RGBA");im.thumbnail((w,w));a=im.getchannel("A").point(lambda v:255 if v>40 else 0);return im.crop(a.getbbox())
def name(h,w=420,col=(247,235,212)):
    p=B/f"api/{h['s']}_name.png"
    if not p.exists():
        import cairosvg;cairosvg.svg2png(url=str(B/f"api/{h['s']}_name.svg"),write_to=str(p),output_width=1100)
    im=Image.open(p).convert("RGBA");im=im.crop(im.getchannel("A").getbbox());im.thumbnail((w,w));out=Image.new("RGBA",im.size,col+(0,));out.putalpha(im.getchannel("A"));return out
logo=uri(Image.open(next(B.glob("img/*logo_192*"))).convert("RGBA").resize((112,112),Image.LANCZOS))
grain=open("/home/nathanael/repos/Website/dl-brand/world/grain.svg","rb").read()
GR="data:image/svg+xml;base64,"+base64.b64encode(grain).decode()
ROUGH='<svg width=0 height=0 style="position:absolute"><filter id=r x="-5%" y="-10%" width="110%" height="120%"><feTurbulence type=fractalNoise baseFrequency=".045" numOctaves=3 seed=8 /><feDisplacementMap in=SourceGraphic scale=9 /></filter><filter id=t x="-5%" y="-5%" width="110%" height="110%"><feTurbulence type=fractalNoise baseFrequency=".03" numOctaves=4 seed=3 /><feDisplacementMap in=SourceGraphic scale=16 /></filter></svg>'
BASE=FONT+"*{box-sizing:border-box;margin:0}html{padding:0!important}body{font:18px/1.5 Man;margin:0;overflow-x:hidden}a{color:inherit;text-decoration:none}ul{list-style:none;padding:0}img{display:block}"
def ring(w,h,anchor=.5):
    p=Image.open(E/"ring/banner.png").convert("RGB");return ImageOps.fit(p,(w,h),Image.LANCZOS,centering=(.5,anchor))
