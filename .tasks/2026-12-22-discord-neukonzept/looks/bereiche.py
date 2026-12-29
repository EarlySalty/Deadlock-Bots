import sys, io, base64
import compose as c
from PIL import Image
c.OUT=c.B/"bereiche"; c.OUT.mkdir(exist_ok=True)
A=[("Information","willkommen, regelwerk, server-support, deadlock-rang","code",[("DEUTSCHE DEADLOCK","COMMUNITY"),("COMMUNITY","REGELWERK"),("SERVER","UNTERSTÜTZEN"),("ACCOUNT","VERKNÜPFEN")]),
("Voice","sprachkanal-verwalten, Sprachkanal erstellen","geist",[("SPRACHKANAL","ERSTELLEN"),("SPRACHKANAL","VERWALTEN")]),
("Community","mitspieler-suche, frag-die-community","bar",[("MITSPIELER","FINDEN"),("FRAG DIE","COMMUNITY")]),
("Neue Spieler","so-läufts-hier, mitspieler-suche","abend",[("NEUE","SPIELER"),("SO GEHT'S","ANLEITUNG")]),
("Coaching","coaching-anfragen, Coaching-Threads","laden",[("DEADLOCK","COACHING")]),
("Streamer","deadlock-streamer, streamer-partner-werden","rot",[("DEADLOCK","STREAMER")]),
("Turniere und Scrims","turnier-ankündigungen, scrims","ring",[("DEADLOCK","TURNIERE")]),
("Custom Games","custom-games-chat","plakat",[("CUSTOM","GAMES")]),
("Support","support-ticket-eröffnen","ubahn",[("SUPPORT","TICKET")])]
def uri(p):
    im=Image.open(p); im.thumbnail((840,840),Image.LANCZOS); o=io.BytesIO(); im.save(o,"WEBP",quality=80); return "data:image/webp;base64,"+base64.b64encode(o.getvalue()).decode()
h='<!doctype html><html lang="de"><head><meta charset="utf-8"><style>html{font-family:var(--font-sans)}h2{font-size:18px;margin:26px 0 2px}h2:first-child{margin-top:0}p{margin:0 0 10px;color:var(--muted-foreground);font-size:14px}.g{display:grid;grid-template-columns:repeat(auto-fill,minmax(300px,1fr));gap:12px}img{width:100%;display:block}</style></head><body>'
for t,n,k,bs in A:
    if not (c.B/k/"banner.png").exists(): print("fehlt",k); continue
    h+=f'<h2>{t}</h2><p>{n}</p><div class="g">'
    for i,(a,b) in enumerate(bs):
        c.hero(k,a,b,str(i),300); h+=f'<img alt="{b.title()}" src="{uri(c.OUT/f"{k}-{i}.png")}">'
    h+='</div>'
(c.B/"bereiche.html").write_text(h+'</body></html>'); print(len(h))
