import json,sys
from concurrent.futures import ProcessPoolExecutor
from PIL import Image,ImageOps,ImageFilter
A=json.load(open('api.json'))
def one(n):
    a=A[n];s=a['s'];c=a['col']['style_hex'].lstrip('#');c=[int(c[i:i+2],16) for i in (0,2,4)]
    g=.3*c[0]+.6*c[1]+.1*c[2]
    base=tuple(int((v*.8+g*.2)*.34+8) for v in c)
    b=Image.open(f'api/{s}_bg.webp').convert('RGBA')
    st=b.resize((1920,1084),Image.LANCZOS);o=Image.new('RGBA',st.size,base+(255,));o.alpha_composite(st)
    o.convert('RGB').crop((0,120,1920,840)).save(f'e/{s}_stage.webp',quality=80)
    p=Image.open(f'api/{s}_card.webp').convert('RGBA')
    x0,y0,x1,y1=p.getbbox()
    if y1<372:
        q=p.crop((x0,y0,x1,y1));z=280/q.width;q=q.resize((280,round(q.height*z)),Image.LANCZOS);p=Image.new('RGBA',(280,380));p.paste(q,(0,380-q.height))
    p.save(f'e/{s}_p.webp',quality=90)
    k=b.resize((1063,600),Image.LANCZOS)
    f=Image.new('RGBA',(280,380),tuple(int(v*1.5) for v in base)+(255,))
    f.alpha_composite(k.crop((560,90,840,470)))
    f.alpha_composite(p);f.convert('RGB').save(f'e/{s}_strip.webp',quality=84)
    return n
if __name__=='__main__':
    with ProcessPoolExecutor(4) as x:print(len(list(x.map(one,A))))
    o=Image.new('RGB',(11*142,4*192))
    for i,n in enumerate(sorted(A)):o.paste(Image.open(f"e/{A[n]['s']}_strip.webp").resize((140,190)),(i%11*142,i//11*192))
    o.save('e/sheet.png')
