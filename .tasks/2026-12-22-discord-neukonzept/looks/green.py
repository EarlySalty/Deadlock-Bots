import sys
sys.argv=[sys.argv[0],"geist"]
import compose as c
from PIL import Image
c.OUT=c.B/"green"; c.OUT.mkdir(exist_ok=True)
S={"hero":("DEUTSCHE DEADLOCK","COMMUNITY"),"router-hero":("DEADLOCK","ROUTER"),"regelwerk-hero":("COMMUNITY","REGELWERK"),"support-hero":("SERVER","UNTERSTÜTZEN"),"faq-hero":("SERVER","FAQ"),"divider-anleitung":("SO GEHT'S","ANLEITUNG"),"divider-coaching":("DEADLOCK","COACHING"),"divider-lane-erstellen":("SPRACHKANAL","ERSTELLEN"),"divider-lane-verwalten":("SPRACHKANAL","VERWALTEN"),"divider-mitspieler-finden":("MITSPIELER","FINDEN"),"rang-guide-hero":("ACCOUNT","VERKNÜPFEN"),"rang-guide-schritt-1":("SCHRITT 1","STEAM ANMELDEN"),"rang-guide-hilfe":("HILFE","WENN'S MAL HAKT")}
for n,(a,b) in S.items(): c.hero("geist",a,b,n,300)
s=Image.new("RGB",(1130,7*160),(36,36,41))
for i,n in enumerate(S):
    im=Image.open(c.OUT/f"geist-{n}.png").resize((550,150)); s.paste(im,(10+i%2*560,5+i//2*160),im)
s.save(c.B/"chk-green.png")
