import numpy as np
from PIL import Image, ImageDraw, ImageFilter
im = Image.open("rot/banner.png").convert("RGB"); a = np.asarray(im, float)
X0, Y0, Z = 840, 130, 3
yy, xx = np.mgrid[0:im.height, 0:im.width]; zx, zy = (xx-X0)*Z, (yy-Y0)*Z
out = np.hypot((zx-537)/450, (zy-797)/472); inn = np.hypot((zx-537)/382, (zy-797)/407)
ring = (out < 1) & (inn > 1)
keep = Image.new("L", im.size, 0); d = ImageDraw.Draw(keep)
def R(x0, y0, x1, y1): d.rectangle((X0+x0/Z, Y0+y0/Z, X0+x1/Z, Y0+y1/Z), fill=255)
for r in ((296,1062,366,1330),(370,1186,434,1330),(599,1074,667,1330),(692,1130,760,1330),(534,1225,596,1330),(141,1132,206,1330),(206,1226,274,1330),(0,1290,1200,1470),(160,1066,186,1140),(228,1156,250,1230),(390,1126,414,1192),(552,1152,574,1230),(676,1204,694,1262),(662,1258,712,1330)): R(*r)
k = np.asarray(keep) > 0
hole = ring & ~k
src = ~hole & ~k
f = a.copy(); f[hole] = np.median(a[src & (out < 1.1) & (inn > .85)], 0)
w = (hole | src).astype(float)
b = (slice(Y0-10, Y0+490), slice(X0-10, X0+410))
F, W_, H = f[b], w[b], hole[b]
for _ in range(6000):
    n = np.zeros_like(F); s = np.zeros(F.shape[:2])
    for ax, sh, g in ((0,1,1.6),(0,-1,1.6),(1,1,1.),(1,-1,1.)):
        q = np.roll(W_, sh, ax)*g; n += np.roll(F, sh, ax)*q[...,None]; s += q
    m = n/np.maximum(s, 1e-6)[...,None]; F[H] = m[H]
f[b] = F
rng = np.random.default_rng(3); g = np.asarray(Image.fromarray((rng.normal(128,40,(im.height,im.width))).clip(0,255).astype("uint8")).filter(ImageFilter.GaussianBlur(.8)), float)-128
f[hole] += g[hole][:,None]*np.array([.16,.08,.08])
r = Image.fromarray(f.clip(0,255).astype("uint8")); r.save("rot/banner2.png"); r.crop((840,130,1240,620)).resize((800,980)).save("chk-ring.png")
