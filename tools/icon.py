"""Draws the app icon: a cover dropping into a case. Run: python3 tools/icon.py"""

from pathlib import Path

from PIL import Image, ImageDraw

S = 4  # drawn big, then shrunk, for smooth edges
N = 1024 * S
CONGO, DEEP, SPIKE = (61, 34, 230), (19, 11, 60), (255, 212, 38)


def curve(a, b, c, d, steps=60):
    """Points along a Bézier curve."""
    for i in range(steps + 1):
        t = i / steps
        u = 1 - t
        yield tuple(u**3 * p + 3 * u * u * t * q + 3 * u * t * t * r + t**3 * s for p, q, r, s in zip(a, b, c, d))


def icon(background, case, edge, cover, note):
    image = Image.new("RGB", (N, N), background)

    def box(x0, y0, x1, y1):
        return [v * S for v in (x0, y0, x1, y1)]

    # The cover with its eighth note, drawn straight and then tilted.
    art = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    draw = ImageDraw.Draw(art)
    draw.rounded_rectangle(box(222, 216, 802, 796), 44 * S, fill=cover)
    head = Image.new("L", (N, N), 0)
    ImageDraw.Draw(head).ellipse(box(362, 526, 536, 656), fill=255)
    head = head.rotate(20, center=(449 * S, 591 * S), resample=Image.BICUBIC)
    art.paste(note, mask=head)
    stem = 532
    draw.rectangle(box(stem - 36, 302, stem, 580), fill=note)
    flag = [*curve((stem - 36, 302), (stem + 16, 412), (stem + 176, 432), (stem + 118, 576)),
            *curve((stem + 118, 576), (stem + 128, 496), (stem + 62, 454), (stem - 2, 444))]
    draw.polygon([(x * S, y * S) for x, y in flag], fill=note)
    art = art.rotate(7, center=(512 * S, 506 * S), resample=Image.BICUBIC)
    image.paste(art, mask=art.getchannel("A"))

    # The case, in front of it.
    draw = ImageDraw.Draw(image)
    draw.rectangle(box(0, 722, 1024, 1024), fill=case)
    draw.rectangle(box(0, 722, 1024, 756), fill=edge)
    return image.resize((1024, 1024), Image.LANCZOS)


folder = Path(__file__).parent.parent / "LoadIn/Assets.xcassets/AppIcon.appiconset"
icon(CONGO, DEEP, (255, 255, 255), SPIKE, DEEP).save(folder / "icon.png")
icon(DEEP, CONGO, (255, 255, 255), SPIKE, DEEP).save(folder / "icon-dark.png")
icon((0, 0, 0), (70, 70, 70), (255, 255, 255), (215, 215, 215), (20, 20, 20)).save(folder / "icon-tinted.png")
