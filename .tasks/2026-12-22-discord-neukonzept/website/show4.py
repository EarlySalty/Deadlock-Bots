import io,base64
from PIL import Image
P="/home/nathanael/.claude/projects/-home-nathanael-repos-Deadlock-Brain/ab134d72-605d-425c-a51a-a98ebe693756/tool-results/mcp-t3-code-blob-"
def pack(f,crop,w,lim):
    im=Image.open(P+f+".png").convert("RGB");im=im.crop((0,0,im.width,crop));h=round(crop*w/im.width);im=im.resize((w,h),Image.LANCZOS)
    for q in range(86,30,-4):
        o=io.BytesIO();im.save(o,"WEBP",quality=q,method=4)
        if o.tell()<lim:break
    return "data:image/webp;base64,"+base64.b64encode(o.getvalue()).decode()
def out(n,t,b):
    s=f'<!doctype html><html lang="de"><meta charset="utf-8"><title>{t}</title><style>body{{margin:0}}img{{display:block;width:100%;height:auto}}.m{{max-width:390px;margin:auto}}</style>{b}';open(n,"w").write(s);print(n,len(s))
out("show4-1.html","Heldenseite ruhig",f'<img alt="Heldenseite mit Abrams" src="{pack("1798542904811-797ks3",2822,1300,360000)}">')
out("show4-2.html","Nach Klick auf Infernus",f'<img alt="Heldenseite nach Klick auf Infernus" src="{pack("1798542907310-4f0ucl",800,1440,360000)}">')
out("show4-3.html","Handy",f'<img class=m alt="Heldenseite auf dem Handy" src="{pack("1798542904792-1rvbp7",1340,390,360000)}">')
