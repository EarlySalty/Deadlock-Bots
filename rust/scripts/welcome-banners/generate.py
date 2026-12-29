import pathlib
import sys

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

HERE = pathlib.Path(__file__).resolve().parent
OUT = HERE.parents[2] / "assets" / "welcome-banners"
SIZE = (1100, 300)
LOGO_SIZE = 190
LOGO_CENTER = (820, 130)
LOGO_COLOR = (228, 204, 152)
TITLE_WIDTH = 490
TITLE_SIZE = 80
LINE_GAP = 62
STYLES = {
    "geist": {"font": "Metamorphous-Regular.ttf", "top": (236, 255, 238), "bottom": (128, 214, 176), "shadow": (0, 18, 18), "glow": (60, 220, 160)},
    "code": {"font": "Federo-Regular.ttf", "top": (252, 232, 184), "bottom": (204, 156, 86), "shadow": (0, 14, 12)},
    "bar": {"font": "Federo-Regular.ttf", "top": (255, 230, 170), "bottom": (214, 152, 70), "shadow": (0, 12, 16), "dim": True},
    "laden": {"font": "Cinzel.ttf", "top": (252, 226, 166), "bottom": (204, 142, 62), "shadow": (16, 7, 0)},
    "ubahn": {"font": "Federo-Regular.ttf", "top": (250, 228, 176), "bottom": (206, 154, 82), "shadow": (0, 14, 10)},
}
BANNERS = {
    "hero": ("code", "DEUTSCHE DEADLOCK", "COMMUNITY"),
    "regelwerk-hero": ("code", "COMMUNITY", "REGELWERK"),
    "support-hero": ("code", "SERVER", "UNTERSTÜTZEN"),
    "rang-guide-hero": ("code", "ACCOUNT", "VERKNÜPFEN"),
    "rang-guide-schritt-1": ("code", "SCHRITT 1", "STEAM ANMELDEN"),
    "rang-guide-hilfe": ("code", "HILFE", "WENN'S MAL HAKT"),
    "router-hero": ("geist", "DEADLOCK", "ROUTER"),
    "divider-anleitung": ("geist", "SO GEHT'S", "ANLEITUNG"),
    "divider-lane-erstellen": ("geist", "SPRACHKANAL", "ERSTELLEN"),
    "divider-lane-verwalten": ("geist", "SPRACHKANAL", "VERWALTEN"),
    "divider-mitspieler-finden": ("bar", "MITSPIELER", "FINDEN"),
    "divider-coaching": ("laden", "DEADLOCK", "COACHING"),
    "faq-hero": ("ubahn", "SERVER", "FAQ"),
}


def text_width(text, font, spacing):
    return sum(font.getlength(char) + spacing for char in text) - spacing


def fit_font(name, text, size, spacing):
    font = ImageFont.truetype(str(HERE / "fonts" / name), size)
    while text_width(text, font, spacing) > TITLE_WIDTH:
        size -= 2
        font = ImageFont.truetype(str(HERE / "fonts" / name), size)
    return font


def text_mask(x, y, text, font, spacing):
    mask = Image.new("L", SIZE, 0)
    draw = ImageDraw.Draw(mask)
    for char in text:
        draw.text((x, y), char, font=font, fill=255, anchor="ls")
        x += font.getlength(char) + spacing
    return mask


def overlay(image, color, mask):
    layer = Image.new("RGBA", SIZE, color + (0,))
    layer.putalpha(mask)
    image.alpha_composite(layer)


def add_text(image, mask, style):
    if "glow" in style:
        overlay(image, style["glow"], mask.filter(ImageFilter.GaussianBlur(14)).point(lambda v: int(v * 0.75)))
    overlay(image, style["shadow"], ImageChops.offset(mask, 2, 5).filter(ImageFilter.GaussianBlur(4)))
    _, top, _, bottom = mask.getbbox()
    steps = np.clip((np.arange(SIZE[1]) - top) / max(1, bottom - top), 0, 1)[:, None]
    column = np.array(style["top"]) * (1 - steps) + np.array(style["bottom"]) * steps
    fill = Image.fromarray(np.repeat(column[:, None, :], SIZE[0], 1).astype("uint8"), "RGB").convert("RGBA")
    fill.putalpha(mask)
    image.alpha_composite(fill)


def add_logo(image, style):
    logo = Image.open(HERE / "logo.png").convert("RGBA").getchannel("A")
    logo = logo.crop(logo.getbbox())
    logo.thumbnail((LOGO_SIZE, LOGO_SIZE), Image.LANCZOS)
    x, y = LOGO_CENTER
    mask = Image.new("L", SIZE, 0)
    mask.paste(logo, (x - logo.width // 2, y - logo.height // 2))
    if style.get("dim"):
        area = Image.new("L", SIZE, 0)
        ImageDraw.Draw(area).ellipse((x - 95, y - 95, x + 95, y + 95), fill=185)
        overlay(image, style["shadow"], area.filter(ImageFilter.GaussianBlur(42)))
    overlay(image, style["shadow"], mask.filter(ImageFilter.GaussianBlur(9)).point(lambda v: min(255, int(v * 1.5))))
    overlay(image, LOGO_COLOR, mask)


def round_corners(image):
    mask = Image.new("L", SIZE, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, SIZE[0] - 1, SIZE[1] - 1), 18, fill=255)
    image.putalpha(mask)


def render(name):
    key, small, large = BANNERS[name]
    style = STYLES[key]
    image = Image.open(HERE / "plates" / f"{key}.png").convert("RGBA")
    title = fit_font(style["font"], large, TITLE_SIZE, 3)
    cap = -title.getbbox("H", anchor="ls")[1]
    top = (SIZE[1] - cap - LINE_GAP) / 2
    add_text(image, text_mask(62, round(top + 26), small, fit_font(style["font"], small, 36, 7), 7), style)
    add_text(image, text_mask(58, round(top + LINE_GAP + cap), large, title, 3), style)
    add_logo(image, style)
    round_corners(image)
    image.save(OUT / f"{name}.png", optimize=True)


for banner in sys.argv[1:] or BANNERS:
    render(banner)
