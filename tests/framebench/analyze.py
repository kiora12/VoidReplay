"""Aggregate uncapped D3D11 test intervals. Python 3.10+."""
import csv
import json
import math
from pathlib import Path
from statistics import mean
import sys


def read(path, col, scale):
    with path.open(encoding="utf-8-sig", newline="") as src:
        return [r for r in csv.DictReader(src) if 3 * scale <= int(r[col]) < 13 * scale]


def summary(data, card):
    if not data or not card:
        raise ValueError("Missing frames or GPU telemetry")
    intervals = sorted(int(r["frame_us"]) for r in data)
    if any(int(r["present_hr"]) or int(r["occluded"]) or int(r["minimized"]) or
           float(r["gpu_us"]) <= 0 or int(r["frame_us"]) <= 0 for r in data):
        raise ValueError("Invalid GPU timing, hidden window or failed Present")
    return dict(n=len(data), fps=round(1e6 / mean(intervals), 2),
                p99_ms=intervals[math.ceil(0.99 * len(data)) - 1] / 1000,
                draw_ms=round(mean(float(r["gpu_us"]) for r in data) / 1000, 3),
                **{k: round(mean(float(r[k]) for r in card), 2)
                   for k in ("enc", "gpu", "power", "graphics", "video", "temp")})


def analyze(root):
    runs = {}
    groups = {}
    for i, mode in enumerate(("off", "bench-p4", "bench-p2", "bench-p2", "bench-p4", "off"), 1):
        d = root / f"{i}-{mode}"
        data = read(d / "frames.csv", "elapsed_us", 1_000_000)
        card = read(d / "card.csv", "t", 1000)
        runs[d.name] = summary(data, card)
        frames, samples = groups.setdefault(mode, ([], []))
        frames.extend(data)
        samples.extend(card)
    return dict(runs=runs, pooled={k: summary(*v) for k, v in groups.items()})


if __name__ == "__main__":
    print(json.dumps(analyze(Path(sys.argv[1])), indent=2))
