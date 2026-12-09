#!/usr/bin/env python3
"""Draws the read-time charts in docs/images/ from the issue 177 table of this record.

    python3 docs/evidence/read-write-speed/chart.py           # write the images
    python3 docs/evidence/read-write-speed/chart.py --check   # exit 1 if an image is stale

The table in README.md is the only source of the numbers: change it, then run this.
scripts/test_measured_read_chart.py fails while an image is stale.
"""

import math
import sys
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
IMAGES = HERE.parent.parent / "images"
TABLE = "| Log | Read |"
# The rows of the table that the repository's README shows, as (log, read).
FRONT = [
    ("43 segments", "Scan"),
    ("43 segments", "Random read"),
    ("One-record groups, 20 segments", "Scan"),
    ("One-record groups, 20 segments", "Random read"),
]

# GitHub's light and dark colours, as the other images in docs/images use them.
STYLE = """
    .bg { fill: #ffffff; }
    .t { font: 600 20px system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif; fill: #1f2328; }
    .h { font: 600 13px system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif; fill: #1f2328; }
    .s { font: 13px system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif; fill: #1f2328; }
    .m { font: 13px system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif; fill: #59636e; }
    .grid { stroke: #d0d7de; stroke-width: 1; }
    .link { stroke: #8c959f; stroke-width: 2; }
    .before { fill: #59636e; stroke: #ffffff; stroke-width: 2; }
    .after { fill: #0969da; stroke: #ffffff; stroke-width: 2; }
    @media (prefers-color-scheme: dark) {
      .bg { fill: #0d1117; }
      .t, .h, .s { fill: #e6edf3; }
      .m { fill: #9198a1; }
      .grid { stroke: #30363d; }
      .link { stroke: #6e7681; }
      .before { fill: #9198a1; stroke: #0d1117; }
      .after { fill: #4493f8; stroke: #0d1117; }
    }
"""

WIDTH, LEFT, RIGHT, STEP = 960, 340, 840, 30


def rows(markdown):
    """The table's rows as (log, read, p50 before, p50 after), the times as the table writes them."""
    lines = markdown.splitlines()
    start = next(i for i, line in enumerate(lines) if line.startswith(TABLE))
    found = []
    for line in lines[start + 2 :]:
        if not line.startswith("|"):
            break
        log, read, before, after = [cell.strip() for cell in line.strip("|").split("|")][:4]
        found.append((log, read, before.split()[0], after.split()[0]))
    return found


def draw(title, groups):
    """One row per read: a dot at its time before, a dot at its time after, on a scale of tens."""
    times = [float(t) for _, marks in groups for _, before, after in marks for t in (before, after)]
    low, high = math.floor(math.log10(min(times))), math.ceil(math.log10(max(times)))

    def x(time):
        return LEFT + (math.log10(float(time)) - low) / (high - low) * (RIGHT - LEFT)

    top = 132
    height = top + sum(STEP * (len(marks) + bool(head)) for head, marks in groups) + 8
    said = "; ".join(
        f"{label}: {before} µs before, {after} µs after" for _, marks in groups for label, before, after in marks
    )
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" role="img" aria-labelledby="title desc">',
        f'  <title id="title">{escape(title)}</title>',
        f'  <desc id="desc">The median time of one read call of 64 records, before and after. {escape(said)}.</desc>',
        f"  <style>{STYLE}  </style>",
        f'  <rect class="bg" width="{WIDTH}" height="{height}"/>',
        f'  <text class="t" x="24" y="36">{escape(title)}</text>',
        '  <text class="m" x="24" y="60">The median time of one call that reads 64 records. Each step of the scale is 10 times more. Left is faster.</text>',
        '  <circle class="before" cx="30" cy="82" r="6"/><text class="m" x="42" y="86.5">before</text>',
        '  <circle class="after" cx="108" cy="82" r="6"/><text class="m" x="120" y="86.5">after</text>',
    ]
    for power in range(low, high + 1):
        at = x(10**power)
        out.append(f'  <line class="grid" x1="{at:.1f}" y1="{top - 10}" x2="{at:.1f}" y2="{height - 8}"/>')
        out.append(f'  <text class="m" x="{at:.1f}" y="{top - 18}" text-anchor="middle">{10**power:,} µs</text>')
    y = top
    for head, marks in groups:
        if head:
            out.append(f'  <text class="h" x="24" y="{y + STEP / 2 + 4.5:.1f}">{escape(head)}</text>')
            y += STEP
        for label, before, after in marks:
            mid = y + STEP / 2
            out.append(f'  <text class="s" x="{40 if head else 24}" y="{mid + 4.5:.1f}">{escape(label)}</text>')
            out.append(f'  <line class="link" x1="{x(before):.1f}" y1="{mid}" x2="{x(after):.1f}" y2="{mid}"/>')
            # The lower time's label goes left of its dot and the higher one's right, clear of the line.
            for cls, time, other in (("before", before, after), ("after", after, before)):
                side = -1 if float(time) < float(other) or (time == other and cls == "after") else 1
                weight = "h" if cls == "after" else "m"
                anchor = "end" if side < 0 else "start"
                out.append(f'  <circle class="{cls}" cx="{x(time):.1f}" cy="{mid}" r="6"/>')
                out.append(
                    f'  <text class="{weight}" x="{x(time) + 12 * side:.1f}" y="{mid + 4.5:.1f}" text-anchor="{anchor}">{time} µs</text>'
                )
            y += STEP
    return "\n".join(out) + "\n</svg>\n"


def images(markdown=None):
    """Each image's path and its text, from the record's table."""
    table = rows(markdown if markdown is not None else (HERE / "README.md").read_text(encoding="utf-8"))
    front = [(f"{read}, {log[0].lower()}{log[1:]}", b, a) for want in FRONT for log, read, b, a in table if (log, read) == want]
    assert len(front) == len(FRONT), "the table lacks a row that FRONT names"
    by_read = {}
    for log, read, before, after in table:
        by_read.setdefault(read, []).append((log, before, after))
    title = "Time for one read call, before and after"
    return {
        IMAGES / "read-times.svg": draw(title, [(None, front)]),
        IMAGES / "read-times-by-log.svg": draw(title + ", by log", list(by_read.items())),
    }


if __name__ == "__main__":
    stale = 0
    for path, svg in images().items():
        if "--check" not in sys.argv:
            path.write_text(svg, encoding="utf-8")
        elif not path.exists() or path.read_text(encoding="utf-8") != svg:
            print(f"stale: {path}", file=sys.stderr)
            stale = 1
    sys.exit(stale)
