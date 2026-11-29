"""从 assets/reyalpcisum.svg 派生固定尺寸 PNG，供不读取 SVG 的图标主题使用。

只支持当前图标所用的 rect 元素与 g.fill 继承；运行一次即可生成 48/64/128px。
"""

import xml.etree.ElementTree as ET
from pathlib import Path

from PIL import Image, ImageDraw

SOURCE = Path("assets/reyalpcisum.svg")
OUTPUT = Path("assets/hicolor")
SIZES = (48, 64, 128)
SUPERSAMPLE = 8
NAMESPACE = "{http://www.w3.org/2000/svg}"


def color(value: str) -> tuple[int, int, int, int]:
    raw = value.removeprefix("#")
    if len(raw) == 6:
        raw += "ff"
    return (
        int(raw[0:2], 16),
        int(raw[2:4], 16),
        int(raw[4:6], 16),
        int(raw[6:8], 16),
    )


def draw_rect(draw: ImageDraw.ImageDraw, element: ET.Element, scale: float, inherited: str | None) -> None:
    fill = element.get("fill") or inherited or "#000000"
    x = float(element.get("x", 0)) * scale
    y = float(element.get("y", 0)) * scale
    width = float(element.get("width", 0)) * scale
    height = float(element.get("height", 0)) * scale
    radius = float(element.get("rx", 0)) * scale
    draw.rounded_rectangle(
        (x, y, x + width, y + height),
        radius=radius,
        fill=color(fill),
    )


def render(size: int) -> Image.Image:
    root = ET.parse(SOURCE).getroot()
    canvas = Image.new("RGBA", (size * SUPERSAMPLE, size * SUPERSAMPLE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    scale = size * SUPERSAMPLE / 512

    for child in root:
        if child.tag == f"{NAMESPACE}rect":
            draw_rect(draw, child, scale, None)
        elif child.tag == f"{NAMESPACE}g":
            inherited = child.get("fill")
            for sub in child:
                if sub.tag == f"{NAMESPACE}rect":
                    draw_rect(draw, sub, scale, inherited)

    return canvas.resize((size, size), Image.Resampling.LANCZOS)


def main() -> None:
    for size in SIZES:
        target = OUTPUT / f"{size}x{size}" / "apps" / "reyalpcisum.png"
        target.parent.mkdir(parents=True, exist_ok=True)
        render(size).save(target)
        print(target)


if __name__ == "__main__":
    main()
