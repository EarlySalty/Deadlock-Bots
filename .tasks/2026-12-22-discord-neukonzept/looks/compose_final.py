import pathlib, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter
S = pathlib.Path(__file__).parent
W = pathlib.Path("/home/nathanael/repos/Deadlock-Bots/.claude/worktrees/discord-neukonzept/rust/scripts/welcome-banners")
ns = {"__file__": str(W / "generate.py"), "__name__": "banner_lib"}
exec(compile((W / "generate.py").read_text().split("def render(name):")[0], "g", "exec"), ns)
base = Image.open(W / "base.png").convert("RGBA")
box = base.getchannel("A").point(lambda v: 255 * (v > 25)).getbbox()
w, h = box[2] - box[0], box[3] - box[1]
TARGET = np.array((62, 42, 23), float)
def field(img):
    a = np.asarray(img.convert("RGB"), float)
    H, B = a.shape[:2]
    return np.median(a[int(H*.2):int(H*.35), int(B*.15):int(B*.45)].reshape(-1, 3), 0)
sheets = []
for n, crop in ((8, None), (9, None)):
    p = Image.open(S / f"banner/art/{n}/plate.png").convert("RGB")
    f = p.copy()
    for xy in ((0, 0), (p.width-1, 0), (0, p.height-1), (p.width-1, p.height-1), (p.width//2, 0), (p.width//2, p.height-1)):
        ImageDraw.floodfill(f, xy, (255, 0, 255), thresh=30 if n == 8 else 12)
    out = (np.asarray(f) == (255, 0, 255)).all(2)
    alpha = Image.fromarray((~out * 255).astype("uint8")).filter(ImageFilter.MedianFilter(5))
    bb = alpha.getbbox()
    img = p.convert("RGBA"); img.putalpha(alpha.filter(ImageFilter.GaussianBlur(.7)))
    img = img.crop(bb)
    before = field(img)
    lift = np.clip((TARGET - before) / (1 - before / 255), 0, None)
    a = np.asarray(img, float).copy()
    a[..., :3] = lift + a[..., :3] * (1 - lift / 255)
    img = Image.fromarray(a.round().astype("uint8"), "RGBA")
    print(n, "bbox", bb, "ratio", round(img.width/img.height, 2), "field", before, "->", field(img))
    c = Image.new("RGBA", base.size, (0, 0, 0, 0))
    c.paste(img.resize((w, h), Image.LANCZOS), box[:2])
    ns["add_logo"](c); ns["add_title"](c, "DEUTSCHE DEADLOCK", "COMMUNITY")
    c.crop(box).resize((1100, 300), Image.LANCZOS).save(S / f"style_{n}.png")
