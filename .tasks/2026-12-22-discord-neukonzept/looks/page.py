import base64, io, pathlib
from PIL import Image
B = pathlib.Path(__file__).parent
BW=1000
def d(n, w=None):
    im = Image.open(B/"out"/f"{n}.png").convert("RGBA")
    if w: im.thumbnail((w,w), Image.LANCZOS)
    o = io.BytesIO(); im.save(o,"WEBP",quality=84); return "data:image/webp;base64,"+base64.b64encode(o.getvalue()).decode()
def big(n): return f'<img class="w" alt="" src="{d(n,BW)}">'
def ic(k,n): return f'<img alt="" src="{d(f"{k}-i-{n}",48)}">'
def b(k,n,t,c=""): return f'<span class="b {c}">{ic(k,n)}{t}</span>'
def row(*x): return '<div class="r">'+"".join(x)+'</div>'
def card(col,*x): return f'<div class="c" style="border-left-color:{col}">'+"".join(x)+'</div>'
LFG='Dein Gesuch landet in <span class="ch">#mitspieler-suche</span>.'
STAT='<b>Haze</b> ist Owner · <b>4 von 6</b> Plätzen · Ranked'
MOD='Eine Sperre gilt für alle Kanäle des Owners, bis sie aufgehoben wird.'
def geist():
    k="geist"; g="#3fae86"
    return card(g,big(k+"-lane"),f'<p>{STAT}</p>')+card(g,big(k+"-s-kanal"),row(b(k,"rename","Umbenennen"),b(k,"limit","Limit"),b(k,"mode","Modus")))+card(g,big(k+"-s-mod"),f'<p>{MOD}</p>',row(b(k,"kick","Kick"),b(k,"ban","Ban"),b(k,"unban","Entbannen"),b(k,"crown","Übernehmen","off")))+card(g,big(k+"-s-lfg"),f'<p>{LFG}</p>',row(b(k,"sucht","Gesuch posten","g")))
def rot():
    k="rot"; g="#8e1f2b"
    def s(i,h,t,*bs): return f'<h4>{h}</h4><p>{t}</p>'+row(*bs)
    return card(g,big(k+"-lane"),f'<p>{STAT}</p><hr>',s("rename","Kanal","Name, Plätze und Modus ändern.",b(k,"rename","Umbenennen"),b(k,"limit","Limit"),b(k,"mode","Modus")),"<hr>",s("crown","Owner","Geht der Owner, übernimmt, wer am längsten im Kanal ist.",b(k,"crown","Übernehmen","off")),"<hr>",s("ban","Moderation",MOD,b(k,"kick","Kick","d"),b(k,"ban","Ban","d"),b(k,"unban","Entbannen")),"<hr>",s("sucht","Mitspieler gesucht?",LFG,b(k,"sucht","Gesuch posten")))
def plakat():
    k="plakat"; g="#ba3a1c"
    o=[("rename","Umbenennen","Gib deinem Kanal einen eigenen Namen"),("limit","Limit","Plätze festlegen"),("mode","Modus","Casual, Ranked oder Street Brawl"),("kick","Kick","Spieler aus dem Kanal werfen"),("ban","Ban","Spieler für deine Kanäle sperren"),("unban","Entbannen","Sperre aufheben"),("crown","Übernehmen","Owner werden, wenn keiner da ist")]
    return card(g,big(k+"-lane"),f'<p>{STAT}</p>',f'<div class="sel">Was willst du ändern?<i>▾</i></div>','<div class="opt">'+"".join(f'<div>{ic(k,i)}<span><b>{t}</b><small>{x}</small></span></div>' for i,t,x in o)+'</div>',big(k+"-s-lfg"),f'<p>{LFG}</p>',row(b(k,"sucht","Gesuch posten","d")))
def coach(k,col): return card(col,big(k+"-coach"),'<p><b>Beispielspieler</b> mit Coach <span class="ch">@Beispielcoach</span><br>Rang Emissary 3 · Held Haze · Abends, Wochenende</p>')
CSS='''html{font-family:var(--font-sans)}h2{font-size:21px;margin:40px 0 4px}h2:first-child{margin-top:0}.n{margin:0 0 12px;color:var(--muted-foreground);font-size:15px}.dc{background:#1a1a1e;border-radius:10px;padding:14px;color:#dbdee1;font-size:15px;line-height:1.45}.c{background:#242429;border:1px solid #36363d;border-left:4px solid;border-radius:8px;padding:14px;max-width:560px;box-sizing:border-box}.c+.c{margin-top:8px}.c p{margin:8px 0 0}.c h4{margin:0;font-size:16px;color:#f2f3f5}.c h4+p{margin-top:2px}.c b{color:#f2f3f5}.c hr{border:0;border-top:1px solid #3a3a42;margin:14px 0}.w{display:block;width:100%}p+.w,.opt+.w{margin-top:14px}.r{display:flex;flex-wrap:wrap;gap:8px;margin-top:10px}.b{display:inline-flex;align-items:center;gap:7px;background:#38383f;color:#f2f3f5;border-radius:8px;padding:6px 12px;font-size:14px;font-weight:500}.b img{width:22px;height:22px}.off{opacity:.42}.g{background:#248046}.d{background:#b3262e}.ch{color:#c9cdfb;background:#3a3d6b;border-radius:3px;padding:0 3px}.s{display:flex;justify-content:space-between;gap:14px}.t{width:72px;height:72px;flex:none}.sel{margin-top:12px;border:1px solid #46464e;border-radius:8px;padding:10px 12px;color:#a5a7ae;background:#1e1e22;display:flex;justify-content:space-between}.sel i{font-style:normal}.opt{margin-top:4px;border:1px solid #36363d;border-radius:8px;background:#1e1e22;padding:4px 0}.opt div{display:flex;gap:10px;align-items:center;padding:6px 12px}.opt img{width:26px;height:26px}.opt small{display:block;color:#a5a7ae;font-size:13px}'''
S=[("geist","1: Geisterlicht","Nächtliche Dächer, grünes Geisterlicht. Jeder Bereich mit gemalter Leiste.",geist,"#3fae86"),("rot","2: Roter Samt","Okkultes Theater in Weinrot und Messing. Kleine Symbole nur in den Buttons.",rot,"#8e1f2b"),("plakat","3: Straßenplakat","Alter Plakatdruck in Papier, Schwarz und Rost. Ein Menü statt vieler Buttons.",plakat,"#ba3a1c")]
h='<!doctype html><html lang="de"><head><meta charset="utf-8"><style>'+CSS+'</style></head><body>'
for k,t,n,f,c in S: h+=f'<h2>{t}</h2><p class="n">{n}</p><div class="dc">{f()}{coach(k,c)}</div>'
(B/"embed.html").write_text(h+'</body></html>'); print(len(h))

k,t,n,f,c=S[1]
h='<!doctype html><html lang="de"><head><meta charset="utf-8"><style>'+CSS+'</style></head><body>'+f'<div class="dc">{f()}{coach(k,c)}</div></body></html>'
(B/"rot.html").write_text(h); print(len(h))

def leisten(k,g,style=""):
    return card(g,big(k+"-lane"),f'<p>{STAT}</p>')+card(g,big(k+"-s-kanal"),row(b(k,"rename","Umbenennen"),b(k,"limit","Limit"),b(k,"mode","Modus")))+card(g,big(k+"-s-mod"),f'<p>{MOD}</p>',row(b(k,"kick","Kick"),b(k,"ban","Ban"),b(k,"unban","Entbannen"),b(k,"crown","Übernehmen","off")))+card(g,big(k+"-s-lfg"),f'<p>{LFG}</p>',row(b(k,"sucht","Gesuch posten",style)))
BW=820
N=[("code","4: Art déco, nur mit Code gezeichnet","Kein Bildmodell: Strahlen, Türme und Rahmen kommen aus einem Skript.","#2f9c78"),("laden","5: Kuriositätenladen","Dunkles Holz, Flaschen, Messinglampe.","#8a6233"),("abend","6: Abendrot","Straßenschlucht zur blauen Stunde.","#d9794a"),("ubahn","7: Geister-U-Bahn","Verlassene Station unter der Stadt.","#4c9a86")]
h='<!doctype html><html lang="de"><head><meta charset="utf-8"><style>'+CSS+'</style></head><body>'
for k,t,n,c in N: h+=f'<h2>{t}</h2><p class="n">{n}</p><div class="dc">{leisten(k,c,"g" if k=="code" else "")}{coach(k,c)}</div>'
(B/"neu.html").write_text(h+'</body></html>'); print(len(h))

def lies(n): 
    im=Image.open(B/"green"/f"geist-{n}.png").convert("RGBA"); im.thumbnail((900,900),Image.LANCZOS); o=io.BytesIO(); im.save(o,"WEBP",quality=84); return "data:image/webp;base64,"+base64.b64encode(o.getvalue()).decode()
G=[("Willkommen","hero"),("Router","router-hero"),("Regelwerk","regelwerk-hero"),("Server unterstützen","support-hero"),("FAQ","faq-hero"),("Anleitung","divider-anleitung"),("Coaching","divider-coaching"),("Sprachkanal erstellen","divider-lane-erstellen"),("Sprachkanal verwalten","divider-lane-verwalten"),("Mitspieler finden","divider-mitspieler-finden"),("Account verknüpfen","rang-guide-hero"),("Account verknüpfen, Schritt 1","rang-guide-schritt-1"),("Account verknüpfen, Hilfe","rang-guide-hilfe")]
h='<!doctype html><html lang="de"><head><meta charset="utf-8"><style>html{font-family:var(--font-sans)}.g{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:14px}img{width:100%;display:block}</style></head><body><div class="g">'+"".join(f'<img alt="{t}" src="{lies(n)}">' for t,n in G)+'</div></body></html>'
(B/"gruen.html").write_text(h); print(len(h))
