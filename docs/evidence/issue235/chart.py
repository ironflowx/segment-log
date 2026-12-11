#!/usr/bin/env python3
"""Draws docs/images/flush-growing-file.svg from the table of this record.

    python3 docs/evidence/issue235/chart.py           # write the image
    python3 docs/evidence/issue235/chart.py --check   # exit 1 if it is stale

The table in README.md is the only source of the numbers: change it, then run this.
scripts/test_issue234_235_charts.py fails while the image is stale.
"""

import sys
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
IMAGE = HERE.parent.parent / "images/flush-growing-file.svg"
LAYERS = [
    ("host", "In process, on the host's ext4"),
    ("sparse", "In the guest, on a new volume image"),
    ("written", "In the guest, on an image written before"),
]
FONT = 'system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif'
# GitHub's light and dark colours, as the other images in docs/images use them.
STYLE = f"""
    .bg {{ fill: #ffffff; }}
    .t {{ font: 600 20px {FONT}; fill: #1f2328; }}
    .h {{ font: 600 13px {FONT}; fill: #1f2328; }}
    .s {{ font: 13px {FONT}; fill: #1f2328; }}
    .m {{ font: 13px {FONT}; fill: #59636e; }}
    /* Keeps a label readable where it crosses the grid. */
    .over {{ paint-order: stroke; stroke: #ffffff; stroke-width: 6px; stroke-linejoin: round; }}
    .grid {{ stroke: #d0d7de; stroke-width: 1; }}
    .link {{ stroke: #8c959f; stroke-width: 2; }}
    .append {{ fill: #59636e; stroke: #ffffff; stroke-width: 2; }}
    .rewrite {{ fill: #0969da; stroke: #ffffff; stroke-width: 2; }}
    @media (prefers-color-scheme: dark) {{
      .bg {{ fill: #0d1117; }}
      .t, .h, .s {{ fill: #e6edf3; }}
      .m {{ fill: #9198a1; }}
      .over {{ stroke: #0d1117; }}
      .grid {{ stroke: #30363d; }}
      .link {{ stroke: #6e7681; }}
      .append {{ fill: #9198a1; stroke: #0d1117; }}
      .rewrite {{ fill: #4493f8; stroke: #0d1117; }}
    }}
"""
WIDTH, LEFT, RIGHT, STEP, MOST = 960, 340, 870, 30, 1600


def rows(markdown):
    """The flush p50 in µs, as the table writes it, by (layer, write size, job)."""
    found = {}
    for line in markdown.splitlines():
        cells = [c.strip() for c in line.strip("|").split("|")]
        if line.startswith("|") and len(cells) == 8 and cells[0] in dict(LAYERS):
            found[cells[0], cells[1], cells[2]] = cells[4].split()[0]
    return found


def draw(table):
    def x(time):
        return LEFT + float(time) / MOST * (RIGHT - LEFT)

    assert max(map(float, table.values())) <= MOST
    top = 132
    height = top + STEP * 3 * len(LAYERS) + 12
    sizes = ("16 KiB", "256 KiB")
    said = "; ".join(
        f"{label}, {size}: {table[layer, size, 'append']} µs at the end of a growing file, {table[layer, size, 'rewrite']} µs over written blocks"
        for layer, label in LAYERS
        for size in sizes
    )
    title = "Time for one flush: a growing file against written blocks"
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" role="img" aria-labelledby="title desc">',
        f'  <title id="title">{escape(title)}</title>',
        f'  <desc id="desc">The median fdatasync time after a write. {escape(said)}.</desc>',
        f"  <style>{STYLE}  </style>",
        f'  <rect class="bg" width="{WIDTH}" height="{height}"/>',
        f'  <text class="t" x="24" y="36">{escape(title)}</text>',
        '  <text class="m" x="24" y="60">The median fdatasync after a write of 16 or 256 KiB. Left is faster. EPYC 7502P, Samsung PM983.</text>',
        '  <circle class="append" cx="30" cy="82" r="6"/><text class="m" x="42" y="86.5">growing file, as the log writes today</text>',
        '  <circle class="rewrite" cx="320" cy="82" r="6"/><text class="m" x="332" y="86.5">blocks written before</text>',
    ]
    for tick in range(0, MOST + 1, 400):
        out.append(f'  <line class="grid" x1="{x(tick):.1f}" y1="{top - 10}" x2="{x(tick):.1f}" y2="{height - 8}"/>')
        out.append(f'  <text class="m" x="{x(tick):.1f}" y="{top - 18}" text-anchor="middle">{tick:,} µs</text>')
    y = top
    for layer, label in LAYERS:
        out.append(f'  <text class="h" x="24" y="{y + STEP / 2 + 4.5}">{escape(label)}</text>')
        y += STEP
        for size in sizes:
            mid = y + STEP / 2
            times = {job: table[layer, size, job] for job in ("append", "rewrite")}
            out.append(f'  <text class="s" x="40" y="{mid + 4.5}">{size}</text>')
            out.append(f'  <line class="link" x1="{x(times["append"]):.1f}" y1="{mid}" x2="{x(times["rewrite"]):.1f}" y2="{mid}"/>')
            for job, time in times.items():
                side = -1 if float(time) < max(map(float, times.values())) else 1
                out.append(f'  <circle class="{job}" cx="{x(time):.1f}" cy="{mid}" r="6"/>')
                out.append(
                    f'  <text class="over {"h" if job == "rewrite" else "m"}" x="{x(time) + 12 * side:.1f}" y="{mid + 4.5}" '
                    f'text-anchor="{"end" if side < 0 else "start"}">{int(time):,} µs</text>'
                )
            y += STEP
    return "\n".join(out) + "\n</svg>\n"


def image(markdown=None):
    return draw(rows(markdown if markdown is not None else (HERE / "README.md").read_text(encoding="utf-8")))


if __name__ == "__main__":
    if "--check" not in sys.argv:
        IMAGE.write_text(image(), encoding="utf-8")
    elif IMAGE.read_text(encoding="utf-8") != image():
        sys.exit(f"stale: {IMAGE}")
