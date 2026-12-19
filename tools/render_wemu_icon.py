#!/usr/bin/env python3
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont


ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / "web" / "icons"
MASTER_SIZE = 2048
BASE_SIZE = 512
SCALE = MASTER_SIZE / BASE_SIZE

MAGENTA = "#ff2bbd"
NAVY = "#101326"
CREAM = "#fff4c8"
CYAN = "#00d8ff"
PINK = "#ff8fd4"
WIN_GRAY = "#c7c7c7"
WIN_LIGHT = "#f7f7f7"
WIN_DARK = "#5b5b66"
BLUE = "#0b55d9"
PURPLE = "#7a35ff"


def sc(value: int | float) -> int:
    return int(round(value * SCALE))


def pts(points: list[tuple[int | float, int | float]]) -> list[tuple[int, int]]:
    return [(sc(x), sc(y)) for x, y in points]


def font_path() -> str:
    candidates = [
        "/usr/share/fonts/truetype/quicksand/Quicksand-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansCondensed-Bold.ttf",
    ]
    for candidate in candidates:
        if Path(candidate).exists():
            return candidate
    raise FileNotFoundError("No suitable bold font found")


def fitted_font(draw: ImageDraw.ImageDraw, text: str, max_w: int, max_h: int) -> ImageFont.FreeTypeFont:
    size = sc(84)
    while size > sc(20):
        font = ImageFont.truetype(font_path(), size)
        left, top, right, bottom = draw.textbbox((0, 0), text, font=font)
        if right - left <= max_w and bottom - top <= max_h:
            return font
        size -= sc(2)
    return ImageFont.truetype(font_path(), size)


def hex_rgb(color: str) -> tuple[int, int, int]:
    color = color.lstrip("#")
    return int(color[0:2], 16), int(color[2:4], 16), int(color[4:6], 16)


def horizontal_gradient(
    draw: ImageDraw.ImageDraw,
    box: tuple[int, int, int, int],
    left_color: str,
    right_color: str,
) -> None:
    x0, y0, x1, y1 = box
    lr, lg, lb = hex_rgb(left_color)
    rr, rg, rb = hex_rgb(right_color)
    width = max(1, x1 - x0)
    for x in range(x0, x1):
        t = (x - x0) / width
        color = (
            int(lr + (rr - lr) * t),
            int(lg + (rg - lg) * t),
            int(lb + (rb - lb) * t),
        )
        draw.line((x, y0, x, y1), fill=color)


def draw_icon() -> Image.Image:
    image = Image.new("RGBA", (MASTER_SIZE, MASTER_SIZE), MAGENTA)
    draw = ImageDraw.Draw(image)

    # 90s window shadow, offset like a desktop icon.
    draw.rectangle((sc(86), sc(114), sc(426), sc(410)), fill=NAVY)
    draw.rectangle((sc(100), sc(128), sc(440), sc(424)), fill=CYAN)

    # Window body with Windows 98-style bevels.
    x0, y0, x1, y1 = sc(70), sc(88), sc(422), sc(396)
    draw.rectangle((x0, y0, x1, y1), fill=WIN_GRAY)
    draw.rectangle((x0, y0, x1, y0 + sc(8)), fill=WIN_LIGHT)
    draw.rectangle((x0, y0, x0 + sc(8), y1), fill=WIN_LIGHT)
    draw.rectangle((x0, y1 - sc(8), x1, y1), fill=WIN_DARK)
    draw.rectangle((x1 - sc(8), y0, x1, y1), fill=WIN_DARK)
    draw.rectangle((x0 + sc(10), y0 + sc(10), x1 - sc(10), y1 - sc(10)), outline=NAVY, width=sc(4))

    # Title bar: unmistakably Win98, but tuned for the bright icon palette.
    tx0, ty0, tx1, ty1 = sc(90), sc(110), sc(402), sc(164)
    horizontal_gradient(draw, (tx0, ty0, tx1, ty1), BLUE, PURPLE)
    # Close button and its X are the secondary symbol.
    bx0, by0, bx1, by1 = sc(352), sc(118), sc(390), sc(156)
    draw.rectangle((bx0, by0, bx1, by1), fill=WIN_GRAY)
    draw.rectangle((bx0, by0, bx1, by0 + sc(5)), fill=WIN_LIGHT)
    draw.rectangle((bx0, by0, bx0 + sc(5), by1), fill=WIN_LIGHT)
    draw.rectangle((bx0, by1 - sc(5), bx1, by1), fill=WIN_DARK)
    draw.rectangle((bx1 - sc(5), by0, bx1, by1), fill=WIN_DARK)
    draw.line((sc(362), sc(128), sc(380), sc(146)), fill=NAVY, width=sc(6))
    draw.line((sc(380), sc(128), sc(362), sc(146)), fill=NAVY, width=sc(6))

    # Content panel and centered wordmark.
    draw.rectangle((sc(104), sc(186), sc(388), sc(340)), fill=CREAM)
    draw.rectangle((sc(104), sc(186), sc(388), sc(194)), fill=WIN_DARK)
    draw.rectangle((sc(104), sc(186), sc(112), sc(340)), fill=WIN_DARK)
    draw.rectangle((sc(112), sc(194), sc(388), sc(340)), fill=WIN_LIGHT)

    text = "wemu"
    font = fitted_font(draw, text, sc(238), sc(82))
    left, top, right, bottom = draw.textbbox((0, 0), text, font=font)
    text_w = right - left
    text_h = bottom - top
    draw.text((sc(246) - text_w // 2 - left, sc(260) - text_h // 2 - top), text, font=font, fill=NAVY)
    draw.rectangle((sc(144), sc(316), sc(348), sc(328)), fill=PINK)

    return image


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    master = draw_icon()
    for size in (512, 192, 180):
        icon = master.resize((size, size), Image.Resampling.LANCZOS)
        icon.save(OUT_DIR / f"wemu-icon-{size}.png")


if __name__ == "__main__":
    main()
