"""Generate the desktop application icon set.

Renders a simple, legible mark (a magnifier over a document page) at several
sizes and writes PNGs plus a multi-resolution ICO. No external assets are
needed, so the icon is reproducible from source.
"""

from __future__ import annotations

import os

from PIL import Image, ImageDraw

OUT_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "apps", "desktop", "src-tauri", "icons")

BACKGROUND = (37, 56, 122, 255)   # deep indigo
PAPER = (250, 250, 252, 255)
ACCENT = (110, 150, 255, 255)
HANDLE = (240, 244, 255, 255)


def draw_icon(size: int) -> Image.Image:
    scale = 4
    canvas = size * scale
    image = Image.new("RGBA", (canvas, canvas), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)

    radius = int(canvas * 0.22)
    draw.rounded_rectangle([0, 0, canvas - 1, canvas - 1], radius=radius, fill=BACKGROUND)

    # Document page
    margin = int(canvas * 0.22)
    page_w = int(canvas * 0.40)
    page_h = int(canvas * 0.50)
    page = [margin, margin + int(canvas * 0.04), margin + page_w, margin + int(canvas * 0.04) + page_h]
    draw.rounded_rectangle(page, radius=int(canvas * 0.04), fill=PAPER)

    # Text lines on the page
    line_x0 = page[0] + int(canvas * 0.05)
    line_h = max(2, int(canvas * 0.018))
    for index in range(4):
        top = page[1] + int(canvas * 0.10) + index * int(canvas * 0.075)
        width = page_w - int(canvas * 0.10) - (int(canvas * 0.06) if index == 3 else 0)
        draw.rounded_rectangle(
            [line_x0, top, line_x0 + width, top + line_h],
            radius=line_h // 2,
            fill=ACCENT if index == 0 else (150, 160, 190, 255),
        )

    # Magnifier lens
    lens_r = int(canvas * 0.17)
    lens_cx = int(canvas * 0.63)
    lens_cy = int(canvas * 0.62)
    ring = max(3, int(canvas * 0.035))
    draw.ellipse(
        [lens_cx - lens_r, lens_cy - lens_r, lens_cx + lens_r, lens_cy + lens_r],
        outline=HANDLE,
        width=ring,
    )
    # Handle
    import math

    angle = math.radians(45)
    start_x = lens_cx + int(lens_r * math.cos(angle))
    start_y = lens_cy + int(lens_r * math.sin(angle))
    end_x = lens_cx + int(lens_r * 1.85 * math.cos(angle))
    end_y = lens_cy + int(lens_r * 1.85 * math.sin(angle))
    draw.line([start_x, start_y, end_x, end_y], fill=HANDLE, width=int(ring * 1.4))
    draw.ellipse(
        [end_x - ring, end_y - ring, end_x + ring, end_y + ring],
        fill=HANDLE,
    )

    return image.resize((size, size), Image.LANCZOS)


def main() -> None:
    os.makedirs(OUT_DIR, exist_ok=True)
    sizes = [16, 24, 32, 48, 64, 128, 256, 512, 1024]
    images = {}
    for size in sizes:
        image = draw_icon(size)
        images[size] = image
        if size in (32, 128, 256, 512, 1024):
            image.save(os.path.join(OUT_DIR, f"{size}x{size}.png"))

    images[256].save(
        os.path.join(OUT_DIR, "icon.ico"),
        format="ICO",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    images[512].save(os.path.join(OUT_DIR, "icon.png"))
    print(f"icons written to {OUT_DIR}")


if __name__ == "__main__":
    main()
