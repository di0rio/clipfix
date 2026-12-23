#!/usr/bin/env python3
"""Research tool: bring back the intact frames stranded between the garbage and the first clean keyframe.

    python research/recover_orphans.py <corrupted clip> --out <folder>
    python research/recover_orphans.py <clean clip> --check <seconds>

Those frames (up to half a second) are whole, but the picture they were predicted from is lost, so a
decoder cannot open them. What they do hold is where each pixel was copied from and what was added:

    frame = warp(lost picture) * weight + added

1. Decoding them on top of made-up pictures (flat and sine patterns) reveals warp, weight and added.
2. The first clean keyframe, moved back by one frame, stands in for the last stranded frame. The
   motion is adjusted until pixels copied from the same lost pixel agree.
3. That gives the lost picture, and the lost picture gives every stranded frame. What no later frame
   shows is filled from the next frame, so expect tears where the picture moved a lot.

--check hides 12 frames of a clean clip from the method and prints how close it gets (PSNR of the
brightness, in dB) next to simply freezing the keyframe.

H.264 1920x1080 8-bit without B-frames, as the NVIDIA App records it. Needs numpy, scipy, ffmpeg and
clipfix. Takes about 5 minutes and 3 GB of memory per clip. The input is only read.
"""
import argparse
import json
import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
from scipy.ndimage import gaussian_filter, map_coordinates, median_filter

W, H, CODED_H = 1920, 1080, 1088
LUMA = W * H
FRAME = LUMA * 3 // 2
FPS = 60
Y, X = np.mgrid[0:H, 0:W].astype("f4")
START = b"\0\0\0\1"
PERIODS = (4096, 512, 64)  # coarse to fine: each sine pattern refines the position of the last
AMPLITUDE = 50


# --- H.264 -------------------------------------------------------------------


class Bits:
    def __init__(self, data):
        self.bits = "".join(f"{b:08b}" for b in data)
        self.at = 0

    def u(self, n):
        self.at += n
        return int(self.bits[self.at - n : self.at], 2)

    def ue(self):
        zeros = 0
        while self.u(1) == 0:
            zeros += 1
        return (1 << zeros) - 1 + (self.u(zeros) if zeros else 0)


def ue(v):
    return "0" * ((v + 1).bit_length() - 1) + f"{v + 1:b}"


def escape(data):
    out, zeros = bytearray(), 0
    for b in data:
        if zeros >= 2 and b <= 3:
            out.append(3)
            zeros = 0
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


def pack(bits):
    bits += "0" * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, "big")


class Clip:
    def __init__(self, path):
        self.path = str(path)
        probe = ["ffprobe", "-v", "quiet", "-select_streams", "v"]
        probe += ["-show_entries", "packet=pos,size,pts_time", "-of", "json", self.path]
        packets = json.loads(run(probe))["packets"]
        self.samples = [(int(p["pos"]), int(p["size"]), float(p["pts_time"])) for p in packets]
        self.file = open(self.path, "rb")
        self._parameter_sets()

    def _parameter_sets(self):
        self.file.seek(0, 2)
        end = self.file.tell()
        for back in (min(end, 40_000_000), end):  # moov is usually last
            self.file.seek(end - back)
            tail = self.file.read(back)
            at = tail.rfind(b"avcC")
            if at >= 0:
                break
        else:
            sys.exit("not an H.264 MP4")
        box = tail[at + 4 :]
        n = struct.unpack(">H", box[6:8])[0]
        self.sps = box[8 : 8 + n]
        m = struct.unpack(">H", box[9 + n : 11 + n])[0]
        self.pps = box[11 + n : 11 + n + m]
        r = Bits(self.sps[1:].replace(b"\0\0\3", b"\0\0"))
        profile = r.u(8)
        r.u(16)
        self.sps_id = r.ue()
        if profile in (100, 110, 122, 244):
            if r.ue() != 1 or r.ue() or r.ue():
                sys.exit("only 8-bit 4:2:0 is supported")
            r.u(1)
            if r.u(1):
                sys.exit("scaling matrices are not supported")
        self.frame_num_bits = r.ue() + 4
        self.poc_type = r.ue()
        self.poc_bits = r.ue() + 4 if self.poc_type == 0 else 0
        if self.poc_type == 1:
            sys.exit("picture order type 1 is not supported")
        r.ue()
        r.u(1)
        size = (r.ue() + 1, r.ue() + 1)
        if size != (W // 16, CODED_H // 16) or not r.u(1):
            sys.exit("only progressive 1920x1080 is supported")

    def units(self, i):
        pos, size, _ = self.samples[i]
        self.file.seek(pos)
        data, at, out = self.file.read(size), 0, []
        while at + 4 <= size:
            n = struct.unpack(">I", data[at : at + 4])[0]
            out.append(data[at + 4 : at + 4 + n])
            at += 4 + n
        return out

    def stream(self, idx):
        return b"".join(START + u for i in idx for u in self.units(i))

    def is_keyframe(self, i):
        return any(u and u[0] & 31 == 5 for u in self.units(i))

    def header(self):
        return START + self.sps + START + self.pps

    def pictures(self, key, count):
        """Decoded frames from a clean keyframe on."""
        return decode(self.header() + self.stream(range(key, key + count)), count)

    def made_up_keyframe(self, luma, chroma):
        """A keyframe with exactly these pixels: raw (I_PCM) blocks and a picture set of its own."""
        pps = "".join([ue(77), ue(self.sps_id), "00", ue(0), ue(0), ue(0), "000", "111", "100", "1"])
        out = bytearray()
        bits = ue(0) + ue(7) + ue(77) + "0" * self.frame_num_bits + ue(0) + "0" * self.poc_bits
        bits += "00" + "1" + ue(1)
        luma = np.clip(np.round(luma), 0, 255).astype(np.uint8)
        blocks = luma.reshape(CODED_H // 16, 16, W // 16, 16).swapaxes(1, 2).reshape(-1, 256)
        color = bytes([chroma]) * 128
        for block in blocks:
            out += pack(bits + ue(25)) + block.tobytes() + color
            bits = ""
        return START + b"\x68" + escape(pack(pps)) + START + b"\x65" + escape(bytes(out) + b"\x80")


def run(cmd, data=None):
    return subprocess.run(cmd, input=data, capture_output=True).stdout


def decode(stream, count):
    """The last `count` frames of a raw H.264 stream, as I420 rows."""
    cmd = ["ffmpeg", "-v", "error", "-threads", "2", "-flags", "+output_corrupt"]
    cmd += ["-flags2", "+showall", "-f", "h264", "-i", "-", "-fps_mode", "passthrough"]
    cmd += ["-pix_fmt", "yuv420p", "-f", "rawvideo", "-"]
    frames = np.frombuffer(run(cmd, stream), np.uint8).reshape(-1, FRAME)
    if len(frames) < count:
        sys.exit(f"ffmpeg decoded {len(frames)} of {count} frames")
    return frames[-count:]


# --- pictures ----------------------------------------------------------------


def planes(p):
    c = LUMA * 5 // 4
    half = (H // 2, W // 2)
    return p[:LUMA].reshape(H, W), p[LUMA:c].reshape(half), p[c:].reshape(half)


def double(v):
    return v.repeat(2, 0).repeat(2, 1)


def halve(v):
    return (v[::2, ::2] + v[1::2, ::2] + v[::2, 1::2] + v[1::2, 1::2]) / 4


def join(parts):
    return np.clip(np.concatenate([p.ravel() for p in parts]), 0, 255).astype("f4")


def sample(img, y, x):
    y, x = np.clip(y, 0, img.shape[0] - 1), np.clip(x, 0, img.shape[1] - 1)
    return map_coordinates(img, [y, x], order=1)


def splat(v, y, x, weight):
    """The opposite of sample: put each value at (y, x). Returns the sums and the weights."""
    y0, x0 = np.floor(y).astype(int), np.floor(x).astype(int)
    total, count = np.zeros(LUMA), np.zeros(LUMA)
    for dy in (0, 1):
        for dx in (0, 1):
            a = (1 - np.abs(y - y0 - dy)) * (1 - np.abs(x - x0 - dx)) * weight
            yy, xx = y0 + dy, x0 + dx
            ok = (yy >= 0) & (yy < H) & (xx >= 0) & (xx < W) & (a > 0)
            at = yy[ok] * W + xx[ok]
            total += np.bincount(at, (a * v)[ok], LUMA)
            count += np.bincount(at, a[ok], LUMA)
    return total.reshape(H, W), count.reshape(H, W)


def warp(p, fy, fx):
    y, x, fy2, fx2 = Y[: H // 2, : W // 2], X[: H // 2, : W // 2], fy[::2, ::2] / 2, fx[::2, ::2] / 2
    luma, u, v = planes(p)
    return join([sample(luma, Y + fy, X + fx), sample(u, y + fy2, x + fx2), sample(v, y + fy2, x + fx2)])


def smooth(v, step, size):
    return median_filter(v[::step, ::step], size).repeat(step, 0).repeat(step, 1)


def spread(v, ok):
    """Extend v into the holes, from the finest scale that reaches."""
    out, have, a = np.zeros_like(v), np.zeros(v.shape, bool), ok.astype("f4")
    for s in (3, 8, 20, 50, 120, 300):
        q = max(1, s // 6)
        d = gaussian_filter(a[::q, ::q], s / q)
        n = gaussian_filter((v * a)[::q, ::q], s / q)
        near = np.where(d > 1e-3, n / np.maximum(d, 1e-9), 0).repeat(q, 0).repeat(q, 1)[:H, :W]
        new = (d > 1e-3).repeat(q, 0).repeat(q, 1)[:H, :W] & ~have
        out[new] = near[new]
        have |= new
    out[ok] = v[ok]
    return out


# --- the method --------------------------------------------------------------


class Map:
    """One frame as warp(reference) * weight + added. (y, x): where each pixel was copied from."""

    def __init__(self, probes):
        d = [p.astype("f4") for p in probes]
        self.weight = (d[1] - d[0]) / 100  # the flat pictures are 78 and 178
        self.added = (d[0] + d[1]) / 2 - 128 * self.weight
        flat = 128 * self.weight[:LUMA] + self.added[:LUMA]
        found, k = [], 2
        for _ in "yx":
            at = None
            for period in PERIODS:
                angle = np.arctan2(d[k][:LUMA] - flat, d[k + 1][:LUMA] - flat)
                fine = angle / (2 * np.pi) * period
                at = fine % period if at is None else at + ((fine - at + period / 2) % period - period / 2)
                k += 2
            found.append(at.reshape(H, W))
        self.x, self.y = found
        self.copied = planes(self.weight)[0]

    def motion(self):
        """How far the picture moved since the reference, smoothed."""
        ok = (self.copied > 0.8) & (self.copied < 1.2)
        return [smooth(np.where(ok, v, 0), 8, 7).astype("f4") for v in (Y - self.y, X - self.x)]

    def backward(self):
        """For each pixel of the reference, how far it moves to get to this frame."""
        ok = (self.copied > 0.8) & (self.copied < 1.2)
        ok &= (np.abs(self.x - X) < 200) & (np.abs(self.y - Y) < 200)
        out = []
        for v in (Y - self.y, X - self.x):
            total, count = splat(v, self.y, self.x, ok.astype("f4"))
            out.append(smooth(spread(total / np.maximum(count, 1e-6), count > 0.2), 4, 9))
        return out


def measure(clip, idx):
    """Maps of each frame to the lost picture, and of each frame to the one before it."""
    yy, xx = np.mgrid[0:CODED_H, 0:W].astype("f4")
    seeds = [clip.made_up_keyframe(np.full((CODED_H, W), float(v)), v) for v in (78, 178)]
    for axis in (xx, yy):
        for period in PERIODS:
            for f in (np.sin, np.cos):
                wave = 128 + AMPLITUDE * f(2 * np.pi * axis / period)
                seeds.append(clip.made_up_keyframe(wave, 128))
    header = clip.header()
    frames = [clip.stream([i]) for i in idx]
    chain = [decode(header + s + b"".join(frames), len(idx)) for s in seeds]
    to_lost = [Map([d[j] for d in chain]) for j in range(len(idx))]
    del chain
    with ThreadPoolExecutor(4) as pool:
        to_last = [
            Map(list(pool.map(lambda s, f=f: decode(header + s + f, 1)[0], seeds))) for f in frames
        ]
    return to_lost, to_last


def match(a, b, fy, fx, radius=4, block=20):
    """Refine the motion (fy, fx) so that a(p) = b(p + motion)."""
    best = np.full((H, W), 1e9, "f4")
    by, bx = fy.copy(), fx.copy()
    for dy in range(-radius, radius + 1):
        for dx in range(-radius, radius + 1):
            cost = gaussian_filter(np.abs(a - sample(b, Y + fy + dy, X + fx + dx)), block / 2)
            cost += 0.05 * np.hypot(dy, dx)
            better = cost < best
            best[better] = cost[better]
            by[better], bx[better] = (fy + dy)[better], (fx + dx)[better]
    return smooth(by, 4, 5), smooth(bx, 4, 5)


def last_frame(key, to_lost, to_last, rounds=4):
    """The last stranded frame: the keyframe moved back until copies of one lost pixel agree."""
    luma, m = planes(key)[0], to_lost
    added, weight = planes(m.added)[0], np.maximum(m.copied, 0.5)
    ok = ((m.copied > 0.8) & (m.copied < 1.2)).astype("f4")
    fy, fx = to_last.motion()
    best = None
    for i in range(rounds + 1):
        guess = sample(luma, Y + fy, X + fx)
        own = (guess - added) / weight
        total, count = splat(own, m.y, m.x, ok)
        total, count = sample(total, m.y, m.x), sample(count, m.y, m.x)
        # what the other copies say, this pixel's own vote left out
        others = np.where(count > 1.3, (total - own * 0.45) / np.maximum(count - 0.45, 0.3), own)
        agreed = np.clip(others * m.copied + added, 0, 255)
        error = np.abs(agreed - guess)[ok > 0].mean()
        if best is None or error < best[0]:
            best = error, fy, fx
        if i < rounds:
            fy, fx = match(agreed, luma, fy, fx)
    return warp(key, best[1], best[2]), best[0]


def rebuild(last, to_lost, to_last):
    """Fill the lost picture from the last frame to the first, then rebuild every frame from it."""
    known = np.zeros((H, W), "f4")
    lost = [np.zeros((H, W), "f4") for _ in range(3)]

    def explain(m, fallback):
        share = sample(known, m.y, m.x)
        out = []
        for a, (w, c, f) in enumerate(zip(planes(m.weight), planes(m.added), planes(fallback))):
            if a:
                w, c, f = double(w), double(c), double(f)
            value = sample(lost[a] * known, m.y, m.x) / np.maximum(share, 1e-6) * w + c
            v = np.where(w < 0.05, c, np.where(share > 0.35, value, f))
            out.append(halve(v) if a else v)
        return join(out)

    n = len(to_lost)
    fallback, frame = [None] * n, last
    fallback[-1] = last
    for j in range(n - 1, -1, -1):
        m = to_lost[j]
        if j < n - 1:
            fallback[j] = warp(frame, *to_last[j + 1].backward())
            frame = explain(m, fallback[j])
        ok = (m.copied > 0.7) & (m.copied < 1.3) & (m.x > -1) & (m.x < W) & (m.y > -1) & (m.y < H)
        new = None
        for a, (v, w, c) in enumerate(zip(planes(frame), planes(m.weight), planes(m.added))):
            value = (v - c) / np.maximum(w, 0.5)
            total, count = splat(double(value) if a else value, m.y, m.x, ok.astype("f4"))
            if new is None:
                new = (count > 0.2) & (known == 0)
            lost[a][new] = (total / np.maximum(count, 1e-6))[new]
        known[new] = 1
    return [explain(m, f) for m, f in zip(to_lost, fallback)]


def despeckle(p):
    """Replace lone wrong pixels only."""
    out = []
    for v in planes(p):
        m = median_filter(v, 3)
        out.append(np.where(np.abs(v - m) > 14, m, v))
    return join(out).astype(np.uint8)


def recover(clip, idx, key):
    keyframe = clip.pictures(key, 1)[0].astype("f4")
    to_lost, to_last = measure(clip, idx)
    last, error = last_frame(keyframe, to_lost[-1], to_last[-1])
    return [despeckle(f) for f in rebuild(last, to_lost, to_last)], error


# --- command line ------------------------------------------------------------


def stranded(clip):
    """(first stranded frame, first clean keyframe), from clipfix's own scan."""
    report = json.loads(run(["clipfix", "scan", clip.path, "--json"]) or b"[{}]")[0]
    if not report.get("corrupted_ranges"):
        sys.exit("clipfix found nothing corrupted in this clip")
    end = report["corrupted_ranges"][-1][1]
    first = next((i for i, s in enumerate(clip.samples) if s[2] > end + 0.002), None)
    if first is None:
        sys.exit("nothing clean after the garbage")
    key = first
    while not clip.is_keyframe(key):
        key += 1
        if key == len(clip.samples):
            sys.exit("no clean keyframe after the garbage")
    if key == first:
        sys.exit("no stranded frames: the clean part starts right after the garbage")
    return first, key


def psnr(a, b):
    d = a[:LUMA].astype("f4") - b[:LUMA]
    return 10 * np.log10(255**2 / max((d * d).mean(), 1e-9))


def check(clip, seconds, hide=12):
    start = next(i for i, s in enumerate(clip.samples) if s[2] >= seconds)
    while not clip.is_keyframe(start):
        start += 1
    key = start + 1
    while not clip.is_keyframe(key):
        key += 1
    truth = clip.pictures(start, key - start + 1)
    frames, error = recover(clip, range(start + hide, key), key)
    print(f"{len(frames)} frames, disagreement {error:.2f}\nframe  freeze  recovered")
    for i, f in enumerate(frames):
        print(f"{i:5}  {psnr(truth[-1], truth[hide + i]):6.1f}  {psnr(f, truth[hide + i]):9.1f}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    ap.add_argument("clip", type=Path)
    ap.add_argument("--out", type=Path, help="folder for the recovered frames and 3 s of clean video")
    ap.add_argument("--check", type=float, metavar="SECONDS", help="measure on a clean clip instead")
    args = ap.parse_args()
    if (args.out is None) == (args.check is None):
        ap.error("give either --out or --check")
    clip = Clip(args.clip)
    if args.check is not None:
        return check(clip, args.check)
    dst = args.out / args.clip.name
    if dst.exists():
        sys.exit(f"{dst} already exists")
    first, key = stranded(clip)
    frames, error = recover(clip, range(first, key), key)
    frames += list(clip.pictures(key, min(3 * FPS, len(clip.samples) - key)))
    args.out.mkdir(parents=True, exist_ok=True)
    cmd = ["ffmpeg", "-v", "fatal", "-n", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{W}x{H}"]
    cmd += ["-r", str(FPS), "-i", "-", "-ss", str(clip.samples[first][2])]
    cmd += ["-t", str(len(frames) / FPS), "-i", clip.path, "-map", "0:v", "-map", "1:a?"]
    cmd += ["-c:v", "libx264", "-crf", "14", "-colorspace", "bt709", "-color_primaries", "bt709"]
    cmd += ["-color_trc", "bt709", "-c:a", "aac", "-b:a", "192k", str(dst)]
    subprocess.run(cmd, input=np.array(frames).tobytes(), check=True)
    n = key - first
    print(f"{dst}: {n} frames ({n / FPS:.2f} s) recovered, disagreement {error:.2f} (lower is better)")


if __name__ == "__main__":
    main()
