# Verify real long replay exports. The test game plays silence.
from pathlib import Path
import json
import subprocess as sp
import sys

from mp4_metadata import read_metadata


def verify(file, before, bin_dir):
    metadata = read_metadata(file)
    assert metadata["name"] == file.name
    proc = sp.run([bin_dir / "ffmpeg.exe", "-nostdin", "-v", "error", "-xerror", "-threads", "4",
                   "-i", file, "-map", "0:v:0", "-map", "0:a", "-fps_mode", "passthrough",
                   "-enc_time_base:v", "demux", "-f", "null", "-"], capture_output=True, check=True)
    if proc.stderr:
        raise ValueError(proc.stderr)
    info = json.loads(sp.check_output([bin_dir / "ffprobe.exe", "-v", "error", "-show_entries",
                                      "stream=codec_name,width,height,avg_frame_rate,nb_frames,duration,bit_rate,sample_rate:packet=stream_index,dts_time",
                                      "-of", "json", file]))
    video, audio = info["streams"]
    assert (video["codec_name"], video["width"], video["height"]) == ("h264", 1920, 1080)
    assert audio["codec_name"] == "aac"
    assert metadata["game"] == "fixture.exe"
    mark, = metadata["marks"]
    assert before - 0.1 <= mark <= before + 1.5
    assert 0 <= metadata["duration"] - mark <= 0.1
    pts = [[], []]
    for packet in info["packets"]:
        times = pts[packet["stream_index"]]
        t = float(packet["dts_time"])
        assert not times or t > times[-1]
        times.append(t)
    delta = [round(1000 * (b - a), 3) for a, b in zip(pts[0], pts[0][1:])]
    assert len(pts[0]) == int(video["nb_frames"]) and len(pts[1]) > 0
    return dict(video=video, audio=audio, mark=mark, end_delta=round(metadata["duration"] - mark, 6),
                fps=round(len(pts[0]) / float(video["duration"]), 3), gaps_gt_25ms=sum(t > 25 for t in delta),
                max_gap_ms=max(delta), decode=True, monotonic=True)


if __name__ == "__main__":
    clips = sorted(Path(sys.argv[1]).rglob("*_Clip_*.mp4"))
    assert len(clips) == 2
    print(json.dumps([verify(f, n, Path(sys.argv[2])) for f, n in zip(clips, (30, 30))], indent=2))
