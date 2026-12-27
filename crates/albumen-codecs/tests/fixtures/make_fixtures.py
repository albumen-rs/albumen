"""Generates the JPEG fixtures in this directory. Not run by cargo test.

    python -I make_fixtures.py

The images are synthetic gradients with deterministic pseudo-noise, so they
carry no licence and no private data.
"""

import math
import random
from pathlib import Path

from PIL import Image

W, H = 96, 64


def pixels(seed):
    rng = random.Random(seed)
    out = Image.new("RGB", (W, H))
    px = out.load()
    for y in range(H):
        for x in range(W):
            px[x, y] = tuple(
                int(127 + 120 * math.sin((x + k * 17 + seed) / 9.0) * math.cos(y / (7.0 + k)))
                ^ rng.randrange(12)
                for k in range(3)
            )
    return out


here = Path(__file__).resolve().parent
pixels(1).save(here / "gradient-baseline.jpg", quality=85)
pixels(2).save(here / "gradient-progressive.jpg", quality=85, progressive=True)
pixels(3).save(
    here / "gradient-restarts.jpg", quality=85, restart_marker_blocks=2
)
