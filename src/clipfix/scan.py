"""Probe a clip with ffprobe and find corrupted video samples."""
import json
import subprocess
from dataclasses import dataclass, field
from itertools import groupby
from pathlib import Path

from clipfix.bitstream import UnsupportedCodec, make_validator

EXTENSIONS = {".mp4", ".mov", ".m4v"}
ISLAND = 2  # longest run of "clean" samples between corrupted ones that is still treated as corrupted


class ScanError(Exception):
    pass


@dataclass(eq=False)
class Packet:
    pts: float
    dts: float
    pos: int
    size: int
    key: bool
    bad: bool = False


@dataclass
class Report:
    path: Path
    codec: str = ""
    duration: float = 0.0
    fps: str = "30"  # r_frame_rate as ffprobe prints it, e.g. "60/1"
    packets: list = field(default_factory=list)
    unsupported: bool = False

    @property
    def bad_count(self):
        return sum(p.bad for p in self.packets)

    def runs(self):
        """[(bad, [packets])]: consecutive packets that are all corrupted or all clean."""
        return [(bad, list(g)) for bad, g in groupby(self.packets, key=lambda p: p.bad)]

    def bad_ranges(self):
        """[(first_pts, last_pts)] for each run of consecutive corrupted packets."""
        return [(min(p.pts for p in run), max(p.pts for p in run)) for bad, run in self.runs() if bad]

    def segments(self):
        """[(start, end)] of clean runs, each starting at a keyframe; end (dts of the next corrupted packet) is None at end of file."""
        runs, out = self.runs(), []
        for i, (bad, run) in enumerate(runs):
            key = next((p for p in run if p.key), None)
            if not bad and key:
                out.append((key.pts, runs[i + 1][1][0].dts if i + 1 < len(runs) else None))
        return out

    def trim_start(self):
        """pts of the first keyframe after the last corrupted packet, or None if there is none."""
        runs = self.runs()
        last = max(i for i, (bad, _) in enumerate(runs) if bad)
        return next((p.pts for _, run in runs[last + 1:] for p in run if p.key), None)

    def pad_spans(self):
        """[(start, end)] to blank out: each corrupted run up to the next keyframe (None = to the end)."""
        runs, out = self.runs(), []
        for i, (bad, run) in enumerate(runs):
            if bad:
                end = next((p.pts for _, later in runs[i + 1:] for p in later if p.key), None)
                out.append((min(p.pts for p in run), end))
        return out

    def to_dict(self):
        return {
            "path": str(self.path),
            "codec": self.codec,
            "packets": len(self.packets),
            "corrupted": self.bad_count,
            "corrupted_ranges": [list(r) for r in self.bad_ranges()],
            "clean_segments": [list(s) for s in self.segments()],
            "unsupported": self.unsupported,
        }


def ffprobe(path, *args):
    try:
        out = subprocess.run(["ffprobe", "-v", "error", "-of", "json", *args, str(path)],
                             capture_output=True, text=True, check=True).stdout
    except FileNotFoundError:
        raise ScanError("ffprobe not found on PATH")
    except subprocess.CalledProcessError as e:
        raise ScanError(e.stderr.strip() or "ffprobe failed")
    return json.loads(out)


def parse_hexdump(dump):
    """Decode ffprobe's -show_data hexdump ('00000000: 0164 0032 ...  ascii') into bytes."""
    return bytes.fromhex("".join(line[10:49] for line in dump.splitlines() if line[8:9] == ":").replace(" ", ""))


def scan_file(path):
    """Scan one clip. Raises ScanError when it cannot be probed."""
    path = Path(path)
    info = ffprobe(path, "-select_streams", "v:0", "-show_entries",
                   "stream=codec_name,extradata,r_frame_rate:format=duration", "-show_data")
    if not info.get("streams"):
        raise ScanError("no video stream")
    stream = info["streams"][0]
    report = Report(path, codec=stream.get("codec_name", ""), fps=stream.get("r_frame_rate", "30"),
                    duration=float(info.get("format", {}).get("duration") or 0))
    try:
        check = make_validator(report.codec, parse_hexdump(stream.get("extradata", "")))
    except UnsupportedCodec:
        report.unsupported = True
        return report
    except (ValueError, IndexError):
        raise ScanError("cannot parse the codec configuration record")

    data = ffprobe(path, "-select_streams", "v:0", "-show_entries", "packet=pts_time,dts_time,pos,size,flags")
    with open(path, "rb") as f:
        for raw in data["packets"]:
            if "pos" not in raw:
                raise ScanError("container gives no packet positions")
            t = raw.get("pts_time") or raw.get("dts_time")
            d = raw.get("dts_time") or t
            pkt = Packet(float(t), float(d), int(raw["pos"]), int(raw["size"]), "K" in raw["flags"])
            f.seek(pkt.pos)
            sample = f.read(pkt.size)
            pkt.bad = len(sample) != pkt.size or not check(sample)
            report.packets.append(pkt)
    mark_islands(report)
    return report


def mark_islands(report):
    """Treat 1-2 'clean' samples sandwiched between corrupted ones as corrupted too.

    Random bytes occasionally pass the structural checks (about 0.2-0.5 % of them); a valid
    sample isolated inside a corrupted block is far more likely one of those than real data.
    """
    runs = report.runs()
    for i in range(1, len(runs) - 1):
        bad, run = runs[i]
        if not bad and len(run) <= ISLAND:
            for p in run:
                p.bad = True


def find_clips(paths):
    """Expand files and folders (recursively) into clip paths."""
    for p in map(Path, paths):
        if p.is_dir():
            yield from sorted(f for f in p.rglob("*") if f.suffix.lower() in EXTENSIONS and f.is_file())
        else:
            yield p
