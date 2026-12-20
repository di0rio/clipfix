"""Unit tests: exp-Golomb reader and the false-negative rate of the H.264 / HEVC validators."""
import random
import tempfile
import unittest
from pathlib import Path

from clipfix.bitstream import BitReader, UnsupportedCodec, make_validator
from clipfix.scan import ffprobe, parse_hexdump
from helpers import has_encoder, make_clip, video_packets

SAMPLES = 10_000
MIN_FLAGGED = 0.995


def bits(text):
    text = text.replace(" ", "")
    text += "0" * (-len(text) % 8)
    return int(text, 2).to_bytes(len(text) // 8, "big")


class ExpGolombTests(unittest.TestCase):
    def test_ue(self):
        for code, value in [("1", 0), ("010", 1), ("011", 2), ("00100", 3), ("00111", 6), ("0001000", 7)]:
            self.assertEqual(BitReader(bits(code)).ue(), value, code)

    def test_se(self):
        for code, value in [("1", 0), ("010", 1), ("011", -1), ("00100", 2), ("00101", -2)]:
            self.assertEqual(BitReader(bits(code)).se(), value, code)

    def test_sequence_and_bits(self):
        r = BitReader(bits("1 010 011 101"))
        self.assertEqual([r.ue(), r.ue(), r.ue()], [0, 1, 2])
        self.assertEqual(r.bits(3), 0b101)

    def test_errors(self):
        with self.assertRaises(ValueError):
            BitReader(b"\x00\x00\x00\x00\x00").ue()  # no terminating 1 bit
        with self.assertRaises(ValueError):
            BitReader(b"").bit()


class FalseNegativeTests:
    key = codec = None

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        clip = Path(cls.tmp.name) / "clip.mp4"
        make_clip(clip, cls.key)
        stream = ffprobe(clip, "-select_streams", "v:0", "-show_entries", "stream=codec_name,extradata",
                         "-show_data")["streams"][0]
        cls.check = staticmethod(make_validator(stream["codec_name"], parse_hexdump(stream["extradata"])))
        cls.real = [clip.read_bytes()[p["pos"]:p["pos"] + p["size"]] for p in video_packets(clip)]

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def test_real_samples_pass(self):
        self.assertTrue(all(self.check(s) for s in self.real))

    def test_random_payload_is_flagged(self):
        rng = random.Random(42)
        flagged = 0
        for _ in range(SAMPLES):
            n = rng.randint(20, 3000)
            sample = (n - 4).to_bytes(4, "big") + rng.randbytes(n - 4)  # intact length prefix, random NAL
            flagged += not self.check(sample)
        rate = flagged / SAMPLES
        print(f"\n{self.codec}: {rate:.4%} of {SAMPLES} random samples flagged")
        self.assertGreaterEqual(rate, MIN_FLAGGED)

    def test_broken_chain_is_flagged(self):
        self.assertFalse(self.check(self.real[0][:-1]))
        self.assertFalse(self.check(self.real[0] + b"\x00"))


class H264FalseNegativeTests(FalseNegativeTests, unittest.TestCase):
    key, codec = "h264", "h264"

    @classmethod
    def setUpClass(cls):
        if not has_encoder("libx264"):
            raise unittest.SkipTest("libx264 not available")
        super().setUpClass()


class HevcFalseNegativeTests(FalseNegativeTests, unittest.TestCase):
    key, codec = "hevc", "hevc"

    @classmethod
    def setUpClass(cls):
        if not has_encoder("libx265"):
            raise unittest.SkipTest("libx265 not available")
        super().setUpClass()


class UnsupportedTests(unittest.TestCase):
    def test_unknown_codec(self):
        with self.assertRaises(UnsupportedCodec):
            make_validator("mpeg2video", b"")


if __name__ == "__main__":
    unittest.main()
