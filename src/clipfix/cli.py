"""Command line interface: clipfix scan | fix | watch."""
import argparse
import json
import sys
import time
from pathlib import Path

from clipfix.fix import FixError, fix_file
from clipfix.scan import EXTENSIONS, ScanError, scan_file, find_clips


def fmt(t):
    return "end" if t is None else f"{t:.2f}s"


def print_report(r):
    if r.unsupported:
        print(f"{r.path}: unsupported codec {r.codec!r}, skipped")
        return
    print(f"{r.path}: {r.codec}, {len(r.packets)} packets, {r.bad_count} corrupted")
    for a, b in r.bad_ranges():
        print(f"  corrupted {fmt(a)} .. {fmt(b)}")
    if r.bad_count:
        for a, b in r.segments():
            print(f"  clean segment {fmt(a)} .. {fmt(b)}")


def cmd_scan(args):
    status, results = 0, []
    for path in find_clips(args.paths):
        try:
            r = scan_file(path)
        except (ScanError, OSError) as e:
            print(f"{path}: error: {e}", file=sys.stderr)
            status = 2
            continue
        results.append(r)
        if not args.json:
            print_report(r)
        if r.bad_count and status == 0:
            status = 1
    if args.json:
        print(json.dumps([r.to_dict() for r in results], indent=2))
    return status


def run_fix(path, args):
    try:
        for line in fix_file(path, args.out, args.mode, args.force, args.min_seconds, args.encoder, args.crf):
            print(line)
        return 0
    except (ScanError, FixError, OSError) as e:
        print(f"{Path(path).name}: error: {e}", file=sys.stderr)
        return 2


def cmd_fix(args):
    return max([run_fix(p, args) for p in find_clips(args.paths)], default=0)


def cmd_watch(args):
    watch_dir = Path(args.dir)
    seen = {f: None for f in watch_dir.iterdir()}  # files already there are not "new"
    print(f"watching {watch_dir} every {args.interval}s (Ctrl+C to stop)")
    sizes = {}
    try:
        while True:
            for f in sorted(watch_dir.iterdir()):
                if f in seen or f.suffix.lower() not in EXTENSIONS or not f.is_file():
                    continue
                size = f.stat().st_size
                if sizes.get(f) == size:  # unchanged since the last poll: finished writing
                    seen[f] = None
                    run_fix(f, args)
                sizes[f] = size
            time.sleep(args.interval)
    except KeyboardInterrupt:
        print("stopped")
    return 0


def build_parser():
    ap = argparse.ArgumentParser(prog="clipfix", description=__doc__)
    sub = ap.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("scan", help="report corrupted video samples")
    s.add_argument("paths", nargs="+", help="files or folders (folders are searched recursively)")
    s.add_argument("--json", action="store_true", help="machine-readable output")
    s.set_defaults(fn=cmd_scan)

    def fix_options(p):
        p.add_argument("--out", required=True, help="output folder")
        p.add_argument("--mode", choices=["trim", "segments", "pad"], default="trim")
        p.add_argument("--force", action="store_true", help="overwrite existing outputs")
        p.add_argument("--min-seconds", type=float, default=1.0, help="segments mode: shortest segment to export")
        p.add_argument("--encoder", default="libx264", help="pad mode: ffmpeg video encoder")
        p.add_argument("--crf", type=int, default=18, help="pad mode: quality (-crf)")

    f = sub.add_parser("fix", help="repair corrupted clips (inputs are never modified)")
    f.add_argument("paths", nargs="+")
    fix_options(f)
    f.set_defaults(fn=cmd_fix)

    w = sub.add_parser("watch", help="fix new clips as they appear in a folder")
    w.add_argument("dir")
    w.add_argument("--interval", type=float, default=10, help="seconds between polls")
    fix_options(w)
    w.set_defaults(fn=cmd_watch)
    return ap


def main(argv=None):
    args = build_parser().parse_args(argv)
    return args.fn(args)
