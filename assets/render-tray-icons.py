"""从两份托盘 SVG 派生 SNI pixmap 用的 PNG（1x / 2x）。

只支持当前图标所用的 rect 元素与 g.fill 继承，运行一次即可生成
22px 和 44px 的明暗两版。SVG 仍是源资源，PNG 供 include_bytes! 内嵌。
"""

import xml.etree.ElementTree as ET
from pathlib import Path

from PIL import Image, ImageDraw

SOURCE_DIR = Path("assets")
OUTPUT_DIR = Path("assets/tray")
VARIANTS = ("light", "dark")
SIZES = (22, 44)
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


def render(source: Path, size: int) -> Image.Image:
    root = ET.parse(source).getroot()
    canvas_size = size * SUPERSAMPLE
    canvas = Image.new("RGBA", (canvas_size, canvas_size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    scale = canvas_size / float(root.get("viewBox", "0 0 64 64").split()[2])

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
    for variant in VARIANTS:
        source = SOURCE_DIR / f"reyalpcisum-tray-{variant}.svg"
        for size in SIZES:
            target = OUTPUT_DIR / f"reyalpcisum-tray-{variant}-{size}.png"
            target.parent.mkdir(parents=True, exist_ok=True)
            render(source, size).save(target)
            print(target)


if __name__ == "__main__":
    main()
