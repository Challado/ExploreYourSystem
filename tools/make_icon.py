"""Gera app.ico: o ícone do Explore your System (um bloco escuro com o gráfico de
atividade que também aparece no tray). Uso: python tools/make_icon.py app.ico

Cada tamanho é desenhado em separado, ampliado 8x e reduzido, para que o traço
continue legível em 16 px."""
import io
import struct
import sys

from PIL import Image, ImageDraw

SIZES = [16, 20, 24, 32, 40, 48, 64, 256]
SCALE = 8
# O perfil do gráfico (x, y) em frações do bloco; y cresce para baixo.
PROFILE = [(0.13, 0.64), (0.27, 0.50), (0.39, 0.58), (0.53, 0.31), (0.65, 0.46), (0.78, 0.22), (0.87, 0.33)]
BASE = 0.80


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))


def render(size):
    n = size * SCALE
    margin = n * (0.02 if size >= 32 else 0.0)
    radius = n * 0.21

    # O bloco: degradê vertical azul-noite, cantos arredondados.
    gradient = Image.new("RGBA", (n, n))
    pixels = gradient.load()
    top, bottom = (36, 52, 84, 255), (13, 19, 34, 255)
    for y in range(n):
        color = lerp(top, bottom, y / (n - 1))
        for x in range(n):
            pixels[x, y] = color
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).rounded_rectangle([margin, margin, n - 1 - margin, n - 1 - margin], radius=radius, fill=255)
    tile = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    tile.paste(gradient, (0, 0), mask)

    # Um fio de luz na borda, só nos tamanhos em que cabe.
    if size >= 32:
        edge = Image.new("RGBA", (n, n), (0, 0, 0, 0))
        ImageDraw.Draw(edge).rounded_rectangle(
            [margin, margin, n - 1 - margin, n - 1 - margin], radius=radius, outline=(120, 150, 200, 90), width=max(1, round(n * 0.012))
        )
        tile = Image.alpha_composite(tile, edge)

    points = [(x * n, y * n) for x, y in PROFILE]
    # A área sob a curva, mais forte em cima.
    area = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    ImageDraw.Draw(area).polygon(points + [(points[-1][0], BASE * n), (points[0][0], BASE * n)], fill=(64, 214, 138, 255))
    fade = Image.new("L", (n, n), 0)
    fade_pixels = fade.load()
    for y in range(n):
        t = min(1.0, max(0.0, (y / n - 0.20) / (BASE - 0.20)))
        value = round(150 - 110 * t)
        for x in range(n):
            fade_pixels[x, y] = value
    area.putalpha(Image.composite(fade, Image.new("L", (n, n), 0), area.getchannel("A")))
    tile = Image.alpha_composite(tile, area)

    # A linha do gráfico e a base.
    draw = ImageDraw.Draw(tile)
    stroke = max(round(n * 0.062), round(SCALE * 1.5))
    draw.line(points, fill=(126, 245, 178, 255), width=stroke, joint="curve")
    for x, y in (points[0], points[-1]):
        draw.ellipse([x - stroke / 2, y - stroke / 2, x + stroke / 2, y + stroke / 2], fill=(126, 245, 178, 255))
    if size >= 24:
        base_stroke = max(round(n * 0.03), SCALE)
        draw.line([(points[0][0], BASE * n), (points[-1][0], BASE * n)], fill=(110, 135, 180, 200), width=base_stroke)

    # Nada fora do bloco.
    clipped = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    clipped.paste(tile, (0, 0), mask)
    return clipped.resize((size, size), Image.LANCZOS)


def main(out):
    entries = []
    for size in SIZES:
        data = io.BytesIO()
        render(size).save(data, format="PNG", optimize=True)
        entries.append((size, data.getvalue()))
    offset = 6 + 16 * len(entries)
    header = struct.pack("<HHH", 0, 1, len(entries))
    directory, body = b"", b""
    for size, data in entries:
        directory += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
        body += data
    with open(out, "wb") as f:
        f.write(header + directory + body)
    render(256).save(out + ".preview.png")


main(sys.argv[1])
