"""Measure audio minus video in recordings of fixture.exe. Python 3.10+.

The decoded center patch and the 1 kHz tone use the same presentation
timeline. Never subtract each stream's start time separately. An exactly
periodic source cannot disambiguate a whole-second slip without other cues.
"""
import argparse
import array
import json
import math
from pathlib import Path
import re
import statistics
import subprocess
import sys

RATE = 48000
BLOCK = 240  # Five periods of 1 kHz, i.e. 5 ms
VIDEO = re.compile(rb"Parsed_showinfo_[^\n]*?\bpts:\s*(-?\d+)\b[^\n]*?\bmean:\[(\d+)\]")
AUDIO = re.compile(rb"Parsed_ashowinfo_[^\n]*?\bpts:\s*(-?\d+)\b[^\n]*?\bnb_samples:(\d+)")


def run(command):
    p = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, timeout=300)
    if p.returncode:
        message = p.stderr.decode("utf-8", "replace")[-1400:]
        raise ValueError(f"{command[0]} завершился с кодом {p.returncode}\n{message}")
    return p


def decode(args):
    path = str(args.clip.resolve(strict=True))
    probe = args.ffprobe or str(Path(args.ffmpeg).with_name("ffprobe" + Path(args.ffmpeg).suffix))
    meta = json.loads(run([probe, "-v", "error", "-show_streams", "-of", "json", path]).stdout)
    streams = meta.get("streams", [])
    if not any(s.get("codec_type") == "video" for s in streams):
        raise ValueError("Нет видеопотока.")
    if not 0 <= args.audio < sum(s.get("codec_type") == "audio" for s in streams):
        raise ValueError("Нет выбранного аудиопотока. Для проверки требуется дорожка с импульсами.")
    base = [args.ffmpeg, "-nostdin", "-hide_banner", "-nostats", "-loglevel", "info",
            "-xerror", "-copyts", "-i", path]
    vp = run(base + ["-map", "0:v:0", "-vf", "crop=iw/20:ih/20,format=gray,settb=AVTB,showinfo",
                     "-fps_mode", "passthrough", "-f", "null", "-"])
    video = [(int(t) / 1e6, int(v)) for t, v in VIDEO.findall(vp.stderr)]
    ap = run(base + ["-map", f"0:a:{args.audio}", "-af",
                     "aformat=sample_fmts=flt:sample_rates=48000:channel_layouts=mono,"
                     f"asetnsamples=n={BLOCK}:p=0,asettb=1/48000,ashowinfo",
                     "-c:a", "pcm_f32le", "-f", "f32le", "-"])
    samples = array.array("f")
    samples.frombytes(ap.stdout)
    if sys.byteorder != "little":
        samples.byteswap()
    # Matched filter at 1 kHz instead of an overall volume threshold.
    # Keep the actual PTS of every block, even after an interval with no data.
    angle = [2 * math.pi * 1000 * n / RATE for n in range(BLOCK)]
    cosine = list(map(math.cos, angle))
    sine = list(map(math.sin, angle))
    audio = []
    pos = 0
    for t, count in AUDIO.findall(ap.stderr):
        n = int(count)
        if n == BLOCK:
            data = samples[pos:pos+n]
            i = sum(x * c for x, c in zip(data, cosine))
            q = sum(x * s for x, s in zip(data, sine))
            audio.append((int(t) / RATE, 2 * math.hypot(i, q) / BLOCK))
        pos += n
    if len(samples) != pos:
        raise ValueError("Не совпадают число декодированных отсчётов и данные ashowinfo.")
    for values, kind in ((video, "видео"), (audio, "аудио")):
        if len(values) < 2:
            raise ValueError(f"Недостаточно данных {kind}. Проверьте декодирование и версию FFmpeg.")
        if any(b[0] <= a[0] for a, b in zip(values, values[1:])):
            raise ValueError(f"Немонотонные PTS {kind}.")
    return video, audio


def edges(values, level):
    """Only complete flashes with a leading dark/quiet sample count."""
    starts = []
    active = values[0][1] >= level
    start = None
    for t, v in values[1:]:
        if v >= level and not active:
            start = t
            active = True
        elif v < level and active:
            if start is not None and 0.020 <= t - start <= 0.260:
                starts.append(start)
            active = False
            start = None
    return starts


def measure(video, audio, limit):
    left = max(video[0][0], audio[0][0])
    right = min(video[-1][0], audio[-1][0])
    # Allow for clipped pulses at the two cuts. Match before ignoring
    # unmatched edge pulses, so a 10 ms shift across a cutoff is harmless.
    def inside(t):
        return left + 0.15 <= t <= right - 0.25

    flashes = edges(video, 160)
    tones = edges(audio, max(0.001, max(v for _, v in audio) * 0.30))
    missing_audio = []
    missing_video = []
    pairs = []
    used = set()
    for v in flashes:
        a = min((t for t in tones if t not in used), key=lambda t: abs(v-t), default=None)
        if a is None or abs(v - a) > 0.40:
            if inside(v):
                missing_audio.append(v)
            continue
        used.add(a)
        pairs.append((v, a, (a-v)*1000))
    for a in tones:
        if a not in used and inside(a):
            missing_video.append(a)
    if len(pairs) < 2:
        raise ValueError(f"Мало полных пар ({len(pairs)}). Вспышек {len(flashes)}, "
                         f"импульсов {len(tones)}. Проверьте источник и запишите хотя бы 5 с.")
    start = pairs[0]
    end = pairs[-1]
    worst = max(abs(p[2]) for p in pairs)
    step = statistics.median(b[0] - a[0] for a, b in zip(video, video[1:]))
    gaps = [round(a[0], 4) for a, b in zip(pairs, pairs[1:]) if b[0] - a[0] > 1.5]
    # Do not silently pass a recording with only a short usable segment
    # near its middle. The generator starts with one second of silence.
    incomplete = start[0]-left > 1.5 or right-end[0] > 1.5
    passed = (worst <= limit + 1e-6 and not missing_audio and not missing_video
              and not gaps and not incomplete)
    return {
        "pass": passed, "count": len(pairs), "threshold_ms": limit,
        "first_ms": round(start[2], 3), "last_ms": round(end[2], 3),
        "drift_ms": round(end[2] - start[2], 3) or 0.0, "max_abs_ms": round(worst, 3),
        "median_frame_ms": round(step * 1000, 3), "audio_block_ms": BLOCK * 1000 / RATE,
        "unmatched_flash_pts_s": missing_audio, "unmatched_tone_pts_s": missing_video,
        "gaps_after_s": gaps, "missing_edge_coverage": incomplete,
        "pairs": [{"video_s": round(v, 6), "audio_s": round(a, 6), "delta_ms": round(d, 3)}
                  for v, a, d in pairs],
    }


def main():
    parser = argparse.ArgumentParser(description="Сравнить вспышки и импульсы VOID Test Pattern.")
    parser.add_argument("clip", type=Path)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--ffprobe")
    parser.add_argument("--audio", type=int, default=0, help="номер аудиодорожки с нуля")
    parser.add_argument("--threshold-ms", type=float, default=80.0)
    parser.add_argument("--json", action="store_true", help="включить метки каждой пары")
    args = parser.parse_args()
    if args.threshold_ms < 0 or not math.isfinite(args.threshold_ms):
        parser.error("Порог должен быть конечным неотрицательным числом.")
    try:
        video, audio = decode(args)
        result = measure(video, audio, args.threshold_ms)
    except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
        print(f"Проверка невозможна. {exc}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print("ПРОЙДЕНО" if result["pass"] else "НЕ ПРОЙДЕНО", f"({result['count']} пар)")
        print(f"Звук минус видео в начале {result['first_ms']:+.1f} мс, "
              f"в конце {result['last_ms']:+.1f} мс, дрейф {result['drift_ms']:+.1f} мс.")
        print(f"Максимальный сдвиг по модулю {result['max_abs_ms']:.1f} мс при пороге "
              f"{result['threshold_ms']:.1f} мс.")
        print(f"Медиана интервала кадров {result['median_frame_ms']:.1f} мс, "
              f"шаг аудио {result['audio_block_ms']:.1f} мс.")
        print(f"Вспышек без звука {len(result['unmatched_flash_pts_s'])}, импульсов без вспышки "
              f"{len(result['unmatched_tone_pts_s'])}, длинных разрывов "
              f"{len(result['gaps_after_s'])}, пропущено начало или конец — "
              f"{'да' if result['missing_edge_coverage'] else 'нет'}.")
        print("Оценка включает задержки генератора, вывода звука и отрисовки окна. "
              "Период 1 с не позволяет однозначно определить сдвиг на целую секунду.")
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
