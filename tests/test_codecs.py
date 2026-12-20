"""End-to-end tests on synthetic clips: scan, trim, segments and pad for each codec."""
import hashlib
import tempfile
import unittest
from pathlib import Path

from clipfix.cli import main
from clipfix.fix import fix_file
from clipfix.scan import scan_file
from helpers import corrupt, decode_errors, duration, frame_mean, has_encoder, make_clip, video_packets

HEAD = 20   # corrupted samples at the start of the "head" clip
MID = range(40, 50)  # corrupted samples in the "mid" clip


class CodecTests:
    key = None  # key into helpers.ENCODERS
    codec = None  # codec_name reported by ffprobe

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        d = Path(cls.tmp.name)
        cls.clean, cls.head, cls.mid = d / "clean.mp4", d / "head.mp4", d / "mid.mp4"
        make_clip(cls.clean, cls.key)
        cls.pkts = video_packets(cls.clean)
        corrupt(cls.clean, cls.head, range(HEAD), keep_prefix=cls.codec != "av1")
        corrupt(cls.clean, cls.mid, MID, keep_prefix=cls.codec != "av1")

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def out_dir(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        return Path(d.name)

    def test_clean_file(self):
        r = scan_file(self.clean)
        self.assertEqual(r.codec, self.codec)
        self.assertEqual(r.bad_count, 0)
        self.assertEqual(main(["scan", str(self.clean)]), 0)

    def test_head_corruption_range(self):
        r = scan_file(self.head)
        self.assertEqual(r.bad_count, HEAD)
        times = [p["pts"] for p in self.pkts[:HEAD]]
        self.assertEqual(len(r.bad_ranges()), 1)
        a, b = r.bad_ranges()[0]
        self.assertAlmostEqual(a, min(times), places=5)
        self.assertAlmostEqual(b, max(times), places=5)
        self.assertEqual(main(["scan", str(self.head)]), 1)

    def test_trim(self):
        keyframe = next(p for p in self.pkts[HEAD:] if p["key"])
        out = self.out_dir()
        fix_file(self.head, out, "trim")
        res = out / "head.mp4"
        r = scan_file(res)
        self.assertEqual(r.bad_count, 0)
        self.assertTrue(r.packets[0].key)
        self.assertAlmostEqual(duration(res), duration(self.clean) - keyframe["pts"], delta=0.1)
        self.assertEqual(decode_errors(res), "")

    def test_segments(self):
        out = self.out_dir()
        fix_file(self.mid, out, "segments", min_seconds=0.5)
        parts = sorted(out.glob("mid.part*.mp4"))
        self.assertEqual([p.name for p in parts], ["mid.part1.mp4", "mid.part2.mp4"])
        for part in parts:
            self.assertEqual(scan_file(part).bad_count, 0)
            self.assertEqual(decode_errors(part), "")

    def test_pad(self):
        out = self.out_dir()
        fix_file(self.mid, out, "pad")
        res = out / "mid.mp4"
        self.assertAlmostEqual(duration(res), duration(self.clean), delta=0.1)
        self.assertEqual(decode_errors(res), "")
        times = [self.pkts[i]["pts"] for i in MID]
        self.assertLess(frame_mean(res, (min(times) + max(times)) / 2), 24)  # black, not garbage
        self.assertGreater(frame_mean(res, 3.5), 40)  # clean part kept

    def test_input_untouched_and_no_overwrite(self):
        before = hashlib.sha256(self.head.read_bytes()).hexdigest()
        out = self.out_dir()
        self.assertIn("->", fix_file(self.head, out, "trim")[0])
        self.assertIn("exists", fix_file(self.head, out, "trim")[0])
        self.assertIn("->", fix_file(self.head, out, "trim", force=True)[0])
        self.assertIn("clean", fix_file(self.clean, out, "trim")[0])
        self.assertEqual(hashlib.sha256(self.head.read_bytes()).hexdigest(), before)


def make_case(name, key, codec, encoder):
    return unittest.skipUnless(has_encoder(encoder), f"{encoder} not available")(
        type(name, (CodecTests, unittest.TestCase), {"key": key, "codec": codec}))


H264Tests = make_case("H264Tests", "h264", "h264", "libx264")
HevcTests = make_case("HevcTests", "hevc", "hevc", "libx265")
Av1Tests = make_case("Av1Tests", "av1-svt" if has_encoder("libsvtav1") else "av1-aom", "av1",
                     "libsvtav1" if has_encoder("libsvtav1") else "libaom-av1")

if __name__ == "__main__":
    unittest.main()
