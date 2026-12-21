"""Verify both aspect changes and movement in a --test-fixture replay clip."""
from itertools import groupby
import json
import sys

from analyze import run


def identify(frame):
    # 160x90 overview. A 4:3 window has 20 black pixels on each side.
    # In fixture.cpp the upper left bar is white, followed by yellow.
    edge = frame[8 * 160 + 8]
    if frame[8 * 160 + 26] < 180 or 40 < edge < 180:
        return None
    margin = 20 if edge <= 40 else 0
    # The purple square crosses row 416 of the 960x540 test pattern.
    row = frame[69 * 160:70 * 160]
    pixels = [i for i, y in enumerate(row) if y >= 95]
    if not 3 <= len(pixels) <= 10 or pixels[0] < margin or pixels[-1] >= 160 - margin:
        return None
    return margin, (pixels[0] + pixels[-1]) / 2


def check(data):
    size = 160 * 90
    count, remainder = divmod(len(data), size)
    if remainder or not 38 <= count <= 60:
        raise ValueError(f"Expected 3.8-6.0 seconds of video, got {count} samples at 10 Hz")
    points = [identify(data[i:i + size]) for i in range(0, len(data), size)]
    if points.count(None) > 2:
        raise ValueError(f"Test pattern missing in {points.count(None)} of {count} samples")
    valid = (p for p in points if p is not None)
    groups = [(margin, list(g)) for margin, g in groupby(valid, key=lambda p: p[0])]
    if [m for m, _ in groups] != [0, 20, 0]:
        raise ValueError(f"Expected side margins 0, 20, 0. Got {[m for m, _ in groups]}")
    result = []
    for (margin, group), minimum in zip(groups, (5, 8, 5)):
        # A full sweep takes two seconds. At 10 Hz the marker should move
        # 5.75 or 7.67 pixels per sample, wrapping at the right edge.
        travel = (160 - 2 * margin) * (960 - 40) / 960
        moves = 0
        stale = 0
        for (_, a), (_, b) in zip(group, group[1:]):
            if 1.5 <= (b - a) % travel <= 17:
                moves += 1
                stale = 0
            else:
                stale += 1
                if stale >= 4:
                    raise ValueError(f"Marker stalled for >= 0.4 s in stage {len(result) + 1}")
        if len(group) < minimum or moves < (len(group) - 1) * 0.65:
            raise ValueError(f"Stage {len(result) + 1}: {moves} moves in {len(group)} samples")
        result.append({"aspect": "4:3" if margin else "16:9", "samples": len(group), "moves": moves})
    return result


if __name__ == "__main__":
    # Timeline sampling also exposes timestamp gaps as repeated positions.
    frames = run([sys.argv[1], "-nostdin", "-v", "error", "-xerror", "-i", sys.argv[2],
                  "-map", "0:v:0", "-vf", "fps=10,scale=160:90:flags=area,format=gray",
                  "-frames:v", "61", "-f", "rawvideo", "-"])
    print(json.dumps(check(frames.stdout)))
