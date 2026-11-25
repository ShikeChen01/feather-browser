"""Regenerates the image fixtures next to this file. Needs Pillow.

The tests never run this; the files it writes are checked in. Every fixture is
the same 16x16 picture of four 8x8 quadrants, so one set of pixel probes
serves all formats:

    top-left  (220, 40, 40)    top-right    (40, 180, 60)
    bottom-left (40, 60, 200)  bottom-right (240, 240, 240)

alpha.png replaces the bottom-right quadrant with half-transparent white and
makes its last pixel fully transparent. anim.gif has a second, black frame
that a first-frame decoder must not show.
"""

from pathlib import Path

from PIL import Image

HERE = Path(__file__).parent
QUADRANTS = [(220, 40, 40), (40, 180, 60), (40, 60, 200), (240, 240, 240)]


def quad(mode="RGB", colors=QUADRANTS):
    image = Image.new(mode, (16, 16))
    for index, color in enumerate(colors):
        left, top = (index % 2) * 8, (index // 2) * 8
        image.paste(color, (left, top, left + 8, top + 8))
    return image


rgb = quad()
rgb.save(HERE / "quad.png")
rgb.save(HERE / "quad.bmp")
rgb.save(HERE / "quad.jpg", quality=95, subsampling=0)
rgb.save(HERE / "quad.webp", lossless=True)
rgb.quantize(colors=4, dither=Image.Dither.NONE).save(HERE / "quad.gif")

black = Image.new("RGB", (16, 16), (0, 0, 0))
frames = [frame.quantize(colors=8, dither=Image.Dither.NONE) for frame in (rgb, black)]
frames[0].save(HERE / "anim.gif", save_all=True, append_images=frames[1:], duration=100, loop=0)

alpha = quad("RGBA", [c + (255,) for c in QUADRANTS[:3]] + [(255, 255, 255, 128)])
alpha.putpixel((15, 15), (0, 0, 0, 0))
alpha.save(HERE / "alpha.png")

for path in sorted(HERE.iterdir()):
    if path.suffix != ".py":
        print(f"{path.name:10} {path.stat().st_size:5} bytes")
