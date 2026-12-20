"""Shared helpers: synthetic clips made with ffmpeg and in-place corruption."""
import functools
import json
import random
import subprocess

ENCODERS = {
    "h264": ["-c:v", "libx264", "-g", "15", "-sc_threshold", "0"],
    "hevc": ["-c:v", "libx265", "-x265-params", "keyint=15:min-keyint=15:scenecut=0:open-gop=0:log-level=error"],
    "av1-svt": ["-c:v", "libsvtav1", "-g", "15"],
    "av1-aom": ["-c:v", "libaom-av1", "-g", "15", "-cpu-used", "8", "-row-mt", "1"],
}


@functools.lru_cache(maxsize=None)
def has_encoder(name):
    try:
        out = subprocess.run(["ffmpeg", "-hide_banner", "-encoders"], capture_output=True, text=True).stdout
    except FileNotFoundError:
        return False
    return f" {name} " in out


def make_clip(path, key):
    """4 s of testsrc + sine, 30 fps, a keyframe every 0.5 s."""
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30:duration=4",
                    "-f", "lavfi", "-i", "sine=frequency=440:duration=4", *ENCODERS[key],
                    "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart", str(path)], check=True)


def video_packets(path):
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                          "packet=pts_time,pos,size,flags", "-of", "json", str(path)],
                         capture_output=True, text=True, check=True).stdout
    return [{"pts": float(p["pts_time"]), "pos": int(p["pos"]), "size": int(p["size"]), "key": "K" in p["flags"]}
            for p in json.loads(out)["packets"]]


def corrupt(src, dst, indices, keep_prefix=True):
    """Copy src to dst, replacing the payload of the given video samples with random bytes.

    keep_prefix keeps the 4-byte NAL length (H.264/HEVC, like the real corruption); AV1 has no
    length prefix, so the whole sample is overwritten.
    """
    rng = random.Random(1234)
    data = bytearray(open(src, "rb").read())
    pkts = video_packets(src)
    skip = 4 if keep_prefix else 0
    for i in indices:
        p = pkts[i]
        data[p["pos"] + skip:p["pos"] + p["size"]] = rng.randbytes(p["size"] - skip)
    open(dst, "wb").write(data)


def decode_errors(path):
    """Lines printed by a full decode with `ffmpeg -v error` (must be empty for a good file)."""
    r = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-f", "null", "-"], capture_output=True, text=True)
    return r.stderr.strip()


def duration(path):
    out = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "json", str(path)],
                         capture_output=True, text=True, check=True).stdout
    return float(json.loads(out)["format"]["duration"])


def frame_mean(path, t):
    """Mean luma (0..255) of the frame at time t."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-ss", str(t), "-i", str(path), "-frames:v", "1",
                          "-pix_fmt", "gray", "-f", "rawvideo", "-"], capture_output=True, check=True).stdout
    return sum(raw) / len(raw)
