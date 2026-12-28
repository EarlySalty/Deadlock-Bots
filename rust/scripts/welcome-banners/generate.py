import pathlib
import sys

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

HERE = pathlib.Path(__file__).resolve().parent
OUT = HERE.parents[2] / "assets" / "welcome-banners"
SIZE = (1100, 300)
CENTER_Y = 249
TEXT_X = 175
TEXT_WIDTH = 720
LOGO_X = 1105
LOGO_WIDTH = 222
LOGO_TINT = (0.84, 0.76, 0.62)
FIELD_LIFT = (34, 24, 15)
GOLD = [
    (0, (250, 222, 160)),
    (0.42, (222, 172, 92)),
    (0.55, (168, 115, 48)),
    (0.72, (218, 165, 84)),
    (1, (132, 86, 32)),
]
BANNERS = {
    "hero": ("DEUTSCHE DEADLOCK", "COMMUNITY"),
    "router-hero": ("DEADLOCK", "ROUTER"),
    "regelwerk-hero": ("COMMUNITY", "REGELWERK"),
    "support-hero": ("SERVER", "UNTERSTÜTZEN"),
    "faq-hero": ("SERVER", "FAQ"),
    "divider-anleitung": ("", "ANLEITUNG"),
    "divider-coaching": ("", "COACHING"),
    "divider-lane-erstellen": ("LANE", "ERSTELLEN"),
    "divider-lane-verwalten": ("LANE", "VERWALTEN"),
    "divider-mitspieler-finden": ("MITSPIELER", "FINDEN"),
    "rang-guide-hero": ("ACCOUNT", "VERKNÜPFEN"),
    "rang-guide-schritt-1": ("SCHRITT 1", "STEAM ANMELDEN"),
    "rang-guide-hilfe": ("HILFE", "WENN'S MAL HAKT"),
}


def lift_field(image):
    pixels = np.asarray(image, float).copy()
    lift = np.array(FIELD_LIFT, float)
    pixels[..., :3] = lift + pixels[..., :3] * (1 - lift / 255)
    return Image.fromarray(pixels.round().astype("uint8"), "RGBA")


def load_font(size, weight):
    font = ImageFont.truetype(str(HERE / "Cinzel.ttf"), size)
    font.set_variation_by_axes([weight])
    return font


def text_width(text, font, spacing):
    return sum(font.getlength(char) + spacing for char in text) - spacing


def draw_spaced(draw, x, y, text, font, spacing):
    for char in text:
        draw.text((x, y), char, font=font, fill=255, anchor="ls")
        x += font.getlength(char) + spacing


def gradient(width, height):
    steps = np.linspace(0, 1, height)
    stops = [stop for stop, _ in GOLD]
    column = np.stack(
        [np.interp(steps, stops, [rgb[c] for _, rgb in GOLD]) for c in range(3)], 1
    )
    return Image.fromarray(np.repeat(column[:, None, :], width, 1).astype("uint8"), "RGB")


def emboss(base, mask):
    left, top, right, bottom = mask.getbbox()
    shadow = Image.new("RGBA", base.size, (0, 0, 0, 0))
    shadow.putalpha(mask.filter(ImageFilter.GaussianBlur(5)).point(lambda v: int(v * 0.95)))
    base.alpha_composite(ImageChops.offset(shadow, 2, 5))
    fill = Image.new("RGB", base.size)
    fill.paste(gradient(right - left, bottom - top), (left, top))
    soft = np.asarray(mask.filter(ImageFilter.GaussianBlur(1.6)), float) / 255
    dy, dx = np.gradient(soft)
    light = np.clip((dy * 0.8 + dx * 0.5) * 3.2, -0.55, 0.6)[..., None]
    color = np.asarray(fill, float)
    color = np.where(light > 0, color + (255 - color) * light, color * (1 + light))
    letters = Image.fromarray(color.astype("uint8"), "RGB").convert("RGBA")
    letters.putalpha(mask)
    base.alpha_composite(letters)


def add_logo(image):
    logo = Image.open(HERE / "logo.png").convert("RGBA")
    logo = logo.resize((LOGO_WIDTH, round(LOGO_WIDTH * logo.height / logo.width)), Image.LANCZOS)
    pixels = np.asarray(logo, float).copy()
    pixels[..., :3] *= LOGO_TINT
    logo = Image.fromarray(pixels.astype("uint8"), "RGBA")
    image.alpha_composite(logo, (LOGO_X - LOGO_WIDTH // 2, CENTER_Y - logo.height // 2))


def add_title(image, small, large):
    size = 80
    while text_width(large, load_font(size, 800), 3) > TEXT_WIDTH:
        size -= 1
    large_font, small_font = load_font(size, 800), load_font(33, 600)
    cap = size * 0.7
    offset = 57 if small else 0
    top = CENTER_Y - (offset + cap) / 2
    mask = Image.new("L", image.size, 0)
    draw = ImageDraw.Draw(mask)
    draw_spaced(draw, TEXT_X + 3, top + 23, small, small_font, 9)
    draw_spaced(draw, TEXT_X, top + offset + cap, large, large_font, 3)
    emboss(image, mask)


def render(name):
    image = lift_field(Image.open(HERE / "base.png").convert("RGBA"))
    add_logo(image)
    add_title(image, *BANNERS[name])
    visible = image.getchannel("A").point(lambda v: 255 * (v > 25)).getbbox()
    image = image.crop(visible).resize(SIZE, Image.LANCZOS)
    image.save(OUT / f"{name}.png", optimize=True)


for banner in sys.argv[1:] or BANNERS:
    render(banner)
