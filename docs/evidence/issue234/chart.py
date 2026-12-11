#!/usr/bin/env python3
"""Draws docs/images/open-one-record-groups.svg from the tables of this record.

    python3 docs/evidence/issue234/chart.py           # write the image
    python3 docs/evidence/issue234/chart.py --check   # exit 1 if it is stale

The tables in README.md are the only source of the numbers: change them, then run this.
scripts/test_issue234_235_charts.py fails while the image is stale.
"""

import sys
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
IMAGE = HERE.parent.parent / "images/open-one-record-groups.svg"
TARGET_MS = 50  # docs/prd.md
OPENS = [("1,000-record groups", "1000-record groups"), ("One-record groups", "1-record groups")]
READS = [
    ("Open and close the file each time", "Open, read and close"),
    ("Keep the file open", "One handle, two reads"),
    ("64 KiB windows", "One handle, 64 KiB windows"),
]
FONT = 'system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif'
# GitHub's light and dark colours, as the other images in docs/images use them.
STYLE = f"""
    .bg {{ fill: #ffffff; }}
    .t {{ font: 600 20px {FONT}; fill: #1f2328; }}
    .h {{ font: 600 13px {FONT}; fill: #1f2328; }}
    .s {{ font: 13px {FONT}; fill: #1f2328; }}
    .m {{ font: 13px {FONT}; fill: #59636e; }}
    .axis {{ stroke: #8c959f; stroke-width: 1; }}
    .target {{ stroke: #1f2328; stroke-width: 2; stroke-dasharray: 5 4; }}
    .bar {{ fill: #0969da; }}
    @media (prefers-color-scheme: dark) {{
      .bg {{ fill: #0d1117; }}
      .t, .h, .s {{ fill: #e6edf3; }}
      .m {{ fill: #9198a1; }}
      .axis {{ stroke: #6e7681; }}
      .target {{ stroke: #e6edf3; }}
      .bar {{ fill: #4493f8; }}
    }}
"""
WIDTH, LEFT, RIGHT, STEP, BAR = 960, 290, 870, 34, 18


def cells(markdown):
    return [[c.strip() for c in line.strip("|").split("|")] for line in markdown.splitlines() if line.startswith("|")]


def one(rows, start, last):
    """The median in the row that starts with `start`, at the column `last` from the end."""
    (row,) = [r for r in rows if r[0].startswith(start)]
    return row[last].split()[0]


def draw(opens, reads):
    most = max(float(ms) for _, ms in opens + reads)

    def length(ms):
        return float(ms) / most * (RIGHT - LEFT)

    top, gap = 84, 46
    second = top + STEP * (len(opens) + 1) + gap
    height = second + STEP * (len(reads) + 1) + 16
    said = "; ".join(f"{label}: {ms} ms" for label, ms in opens + reads)
    title = "Opening a log, by how its newest 4 MiB was written"
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" role="img" aria-labelledby="title desc">',
        f'  <title id="title">{escape(title)}</title>',
        f'  <desc id="desc">Median times, against a target of {TARGET_MS} ms for an open. {escape(said)}.</desc>',
        f"  <style>{STYLE}  </style>",
        f'  <rect class="bg" width="{WIDTH}" height="{height}"/>',
        f'  <text class="t" x="24" y="36">{escape(title)}</text>',
        '  <text class="m" x="24" y="60">Median times in ms, on one scale. Shorter is better. EPYC 7502P, Samsung PM983, warm page cache.</text>',
    ]

    def section(y, head, rows):
        out.append(f'  <text class="h" x="24" y="{y + STEP / 2 + 4.5}">{escape(head)}</text>')
        first = y + STEP
        for at, (label, ms) in enumerate(rows):
            mid = first + STEP * at + STEP / 2
            wide = max(length(ms), 2)
            round_ = min(4, wide / 2)
            out.append(f'  <text class="s" x="40" y="{mid + 4.5}">{escape(label)}</text>')
            out.append(
                f'  <path class="bar" d="M{LEFT} {mid - BAR / 2}h{wide - round_:.1f}q{round_:.1f} 0 {round_:.1f} {round_:.1f}'
                f'v{BAR - 2 * round_:.1f}q0 {round_:.1f} -{round_:.1f} {round_:.1f}h-{wide - round_:.1f}z"/>'
            )
            out.append(f'  <text class="h" x="{LEFT + wide + 8:.1f}" y="{mid + 4.5}">{ms} ms</text>')
        end = first + STEP * len(rows)
        out.append(f'  <line class="axis" x1="{LEFT}" y1="{first}" x2="{LEFT}" y2="{end}"/>')
        return first, end

    first, end = section(top, "The whole open", opens)
    at = LEFT + length(TARGET_MS)
    out.append(f'  <line class="target" x1="{at:.1f}" y1="{first - 6}" x2="{at:.1f}" y2="{end}"/>')
    out.append(f'  <text class="m" x="{at + 8:.1f}" y="{first - 1}">target: {TARGET_MS} ms or less</text>')
    section(second, "Only the reads of the one-record segment, done three ways", reads)
    return "\n".join(out) + "\n</svg>\n"


def image(markdown=None):
    rows = cells(markdown if markdown is not None else (HERE / "README.md").read_text(encoding="utf-8"))
    warm = [r for r in rows if len(r) == 5 and r[1] == "warm"]
    return draw(
        [(label, one(warm, start, 4)) for label, start in OPENS],
        [(label, one([r for r in rows if len(r) == 3], start, 2)) for label, start in READS],
    )


if __name__ == "__main__":
    if "--check" not in sys.argv:
        IMAGE.write_text(image(), encoding="utf-8")
    elif IMAGE.read_text(encoding="utf-8") != image():
        sys.exit(f"stale: {IMAGE}")
