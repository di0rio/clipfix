"""Repair clips: lossless trim, lossless clean segments, or a padded (black) re-encode."""
import subprocess
from pathlib import Path

from clipfix.scan import scan_file


class FixError(Exception):
    pass


def ffmpeg(*args):
    try:
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", *args], check=True, capture_output=True, text=True)
    except FileNotFoundError:
        raise FixError("ffmpeg not found on PATH")
    except subprocess.CalledProcessError as e:
        raise FixError(e.stderr.strip() or "ffmpeg failed")


def cut(src, dst, start, length=None):
    """Lossless cut starting exactly at the keyframe `start`, optionally `length` seconds long."""
    t = ["-t", f"{length:.6f}"] if length is not None else []
    ffmpeg("-y", "-ss", f"{start:.6f}", "-i", str(src), *t, "-map", "0:v:0", "-map", "0:a?",
           "-c", "copy", "-avoid_negative_ts", "make_zero", "-movflags", "+faststart", str(dst))


def verify_clean(dst):
    """The output must scan clean and begin on a keyframe."""
    out = scan_file(dst)
    if out.bad_count or not out.packets or not out.packets[0].key:
        raise FixError(f"{dst.name}: output failed verification")


def pad(src, dst, spans, fps, encoder, crf):
    """Re-encode the video with the corrupted spans drawn black; audio is copied untouched.

    The fps filter first turns the video into constant frame rate so that frames the decoder
    dropped (it may refuse corrupted samples) are filled in and the span still lasts as long as before.
    """
    enable = "+".join(f"gte(t,{a:.6f})*lt(t,{b if b is not None else 1e9:.6f})" for a, b in spans)
    vf = f"fps={fps}:start_time=0,drawbox=x=0:y=0:w=iw:h=ih:color=black:t=fill:enable='{enable}'"
    ffmpeg("-y", "-i", str(src), "-map", "0:v:0", "-map", "0:a?", "-vf", vf,
           "-c:v", encoder, "-crf", str(crf), "-c:a", "copy", "-movflags", "+faststart", str(dst))


def fix_file(src, out_dir, mode="trim", force=False, min_seconds=1.0, encoder="libx264", crf=18):
    """Fix one clip. Returns a list of (status, message) lines; never touches the input."""
    src, out_dir = Path(src), Path(out_dir)
    report = scan_file(src)
    if report.unsupported:
        return [f"{src.name}: unsupported codec {report.codec!r}, skipped"]
    if not report.bad_count:
        return [f"{src.name}: clean, skipped"]

    if mode == "trim":
        start = report.trim_start()
        if start is None:
            return [f"{src.name}: no clean keyframe after the corruption, skipped"]
        jobs = [(out_dir / src.name, start, None)]
    elif mode == "segments":
        segs = [(a, b) for a, b in report.segments() if (b if b is not None else report.duration) - a >= min_seconds]
        if not segs:
            return [f"{src.name}: no clean segment of at least {min_seconds}s, skipped"]
        jobs = [(out_dir / f"{src.stem}.part{i}{src.suffix}", a, None if b is None else b - a)
                for i, (a, b) in enumerate(segs, 1)]
    elif mode == "pad":
        jobs = [(out_dir / src.name, None, None)]
    else:
        raise FixError(f"unknown mode {mode!r}")

    existing = [dst for dst, _, _ in jobs if dst.exists()]
    if existing and not force:
        return [f"{src.name}: output exists ({existing[0].name}), skipped (use --force)"]
    out_dir.mkdir(parents=True, exist_ok=True)

    lines = []
    for dst, start, length in jobs:
        if mode == "pad":
            pad(src, dst, report.pad_spans(), report.fps, encoder, crf)
            lines.append(f"{src.name}: padded {len(report.pad_spans())} span(s) -> {dst}")
        else:
            cut(src, dst, start, length)
            verify_clean(dst)
            lines.append(f"{src.name}: cut at {start:.3f}s -> {dst}")
    return lines
