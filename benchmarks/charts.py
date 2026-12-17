"""Rebuild the static README charts from the recorded Windows trials."""

import csv
from decimal import Decimal
from pathlib import Path
from statistics import median
from xml.sax.saxutils import escape

BASE = Path(__file__).resolve().parent
CASES = {
    "small": "4,096 × 4 KiB",
    "medium": "16 × 32 MiB",
    "large": "1 × 512 MiB",
    "mixed": "1,089 mixed files",
}
MINT, BLUE, GOLD, SLATE = "#34dfaa", "#83b4ff", "#ffbf76", "#b0c1ce"


def groups(source, series, metric, tools, *, kind=None, missing=()):
    with (BASE / source).open(encoding="utf-8", newline="") as f:
        trials = list(csv.DictReader(f))
    for case, workload in CASES.items():
        rows = []
        for tool, label, color in tools:
            if (case, tool) in missing:
                continue
            runs = [r for r in trials if r["case"] == case and r[series] == tool
                    and (kind is None or r["kind"] == kind)]
            if sorted(r["round"] for r in runs) != list("12345678"):
                raise ValueError(f"Expected eight trials for {source}, {case}, {tool}")
            rows.append((label, color, median(Decimal(r[metric]) for r in runs)))
        if rows:
            yield workload, rows


def chart(name, title, data, step, ticks=4):
    data = list(data)
    width, x0, x1 = 880, 331, 744
    height = 90 + sum(32 * len(rows) + 18 for _, rows in data)
    limit = step * ticks
    svg = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-labelledby="title desc">',
        f'<title id="title">{escape(title)}</title>',
        '<desc id="desc">Median milliseconds over eight runs. Lower is faster. '
        + " ".join(workload + " — " + ", ".join(f"{label} {ms:.2f}" for label, _, ms in rows)
                   + "." for workload, rows in data) + '</desc>',
        f'<rect width="{width}" height="{height}" rx="14" fill="#0d171c"/>',
        '<g font-family="Segoe UI, Helvetica, Arial, sans-serif" fill="#eff7fa">',
    ]

    def text(x, y, value, size=17, color="#eff7fa", weight=400, anchor="start"):
        svg.append(f'<text x="{x}" y="{y}" text-anchor="{anchor}" font-size="{size}" '
                   f'font-weight="{weight}" fill="{color}">{escape(value)}</text>')

    text(25, 37, title, 23, weight=700)
    text(854, 36, "Median time (ms)", 17, "#b4c9d1", 500, "end")
    text(25, 72, "Workload", 15, "#aac1ca")
    text(192, 72, "Method", 15, "#aac1ca")
    for i in range(ticks + 1):
        x = x0 + (x1 - x0) * i / ticks
        text(x, 72, f"{i * step:,}", 15, "#aac1ca", anchor="middle")
        svg.append(f'<path d="M{x} 84 V{height - 12}" stroke="#293b44"/>')
    y = 80
    for workload, rows in data:
        svg.append(f'<path d="M24 {y} H856" stroke="#293b44"/>')
        text(25, y + 15 + 16 * len(rows), workload, weight=600)
        for label, color, ms in rows:
            if not 0 <= ms <= limit:
                raise ValueError(f"Adjust the scale for {name}")
            length = ms * (x1 - x0) / limit
            text(192, y + 31, label, 16, "#c6d6de")
            svg.append(f'<rect x="{x0}" y="{y + 18}" width="{length:.3f}" height="14" '
                       f'rx="2" fill="{color}"/>')
            text(854, y + 31, f"{ms:,.2f}", 18, color, 600, "end")
            y += 32
        y += 18
    svg.append("</g></svg>")
    (BASE / f"{name}.svg").write_bytes(("\n".join(svg) + "\n").encode())


if __name__ == "__main__":
    chart("scan", "Rust · Full scan", groups("rust-release.csv", "jobs", "scan_ms", [
        ("4", "4 readers", MINT), ("1", "1 reader", SLATE),
    ], missing={("small", "1"), ("large", "1"), ("mixed", "1")}), 75)

    chart("cache", "Rust · Unchanged files", groups("rust-cache.csv", "mode", "scan_ms", [
        ("verify", "Verify", BLUE), ("cached", "Cached", MINT),
    ], missing={(case, mode) for case in ("small", "mixed") for mode in ("verify", "cached")}), 75)

    chart("commands", "Directory hash · Whole command", groups("cli-trials.csv", "tool", "wall_ms", [
        ("rust", "Rust", MINT), ("go", "Go", BLUE), ("onesvd-hash.sh", "Bash / Python", GOLD),
    ], kind="root"), 550)

    chart("checksums", "File checksums · Whole command", groups("cli-trials.csv", "tool", "wall_ms", [
        ("Get-FileHash", "Get-FileHash", MINT), ("sha256sum", "sha256sum", BLUE),
        ("openssl", "MSYS OpenSSL", GOLD), ("certutil", "CertUtil", SLATE),
    ], kind="files", missing={(case, "certutil") for case in ("small", "medium", "mixed")}), 500)
