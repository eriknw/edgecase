"""Palettes: a swatch of every palette `list_palettes()` lists, for its reference page.

Not a cartoon like the others but a reference sheet, taller than the banner canvas. The
palettes are in their four categories, each headed by the call that lists it, three to a row
in the sorted order of `list_palettes()`. Each palette is its name and a square per color, at
the same pitch in every row, so the rows' lengths compare the palettes' sizes. The squares keep
their own colors in both themes, with a faint ink outline so that the palest and darkest
colors stay apart from the paper.
"""

import math

import edgecase as ec
from core import MARGIN, SIZE_CAPTION, SIZE_NOTE, Scene, W, figure
from edgecase.colors import get_palette

CATEGORIES = ["sequential", "diverging", "qualitative", "viridis"]
COLUMNS = 3
COLUMN_W = (W - 2 * MARGIN) / COLUMNS
NAME_W = 64  # room for the longest name, "Spectral", at SIZE_NOTE
PITCH, SWATCH_W, SWATCH_H = 14, 12, 14
HEADER_H, ROW_H, GAP = 26, 22, 12


def _height() -> float:
    rows = sum(math.ceil(len(ec.list_palettes(c)) / COLUMNS) for c in CATEGORIES)
    return 2 * MARGIN + len(CATEGORIES) * HEADER_H + rows * ROW_H + (len(CATEGORIES) - 1) * GAP


@figure("list_palettes", "palettes", "The palettes",
        "Swatches of the 45 palettes in their four categories, each palette a row of squares, "
        "one per color, after its name. The 18 sequential palettes, such as Blues and YlOrRd, "
        "run from a pale to a dark color in nine steps. The 9 diverging ones, such as RdBu and "
        "Spectral, run between two hues through a light middle in nine steps. The 13 "
        "qualitative ones are sets of distinct colors: 8 in Accent, Dark2, Pastel2 and Set2, "
        "9 in Pastel1 and Set1, 10 in dark, default, pastel, tableau and vibrant, and 12 in "
        "Paired and Set3. The 5 viridis ones, viridis, magma, inferno, plasma and cividis, "
        "run from dark to light in ten steps.",
        height=_height())
def list_palettes(s: Scene) -> None:
    assert sorted(ec.list_palettes()) == sorted(
        name for c in CATEGORIES for name in ec.list_palettes(c)
    )
    y = MARGIN
    for k, category in enumerate(CATEGORIES):
        if k:
            y += GAP
        s.text(MARGIN, y + HEADER_H / 2 - 2, f'list_palettes("{category}")', size=SIZE_CAPTION,
               anchor="start", opacity=0.72)
        y += HEADER_H
        names = ec.list_palettes(category)
        for i, name in enumerate(names):
            x = MARGIN + (i % COLUMNS) * COLUMN_W
            cy = y + (i // COLUMNS) * ROW_H + ROW_H / 2
            s.text(x, cy, name, size=SIZE_NOTE, anchor="start")
            for j, color in enumerate(get_palette(name)):
                x0, y0 = x + NAME_W + j * PITCH, cy - SWATCH_H / 2
                s.path(f"M {x0} {y0} h {SWATCH_W} v {SWATCH_H} h {-SWATCH_W} Z", fill=color,
                       opacity=0.25, width=1)
        y += math.ceil(len(names) / COLUMNS) * ROW_H
