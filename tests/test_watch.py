"""The watch loop: a new file is fixed once its size is stable across two polls."""
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from clipfix.cli import main
from helpers import corrupt, has_encoder, make_clip


@unittest.skipUnless(has_encoder("libx264"), "libx264 not available")
class WatchTests(unittest.TestCase):
    def test_new_file_is_fixed_and_old_one_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            watch, out = tmp / "watch", tmp / "out"
            watch.mkdir()
            make_clip(tmp / "clean.mp4", "h264")
            corrupt(tmp / "clean.mp4", tmp / "bad.mp4", range(20))
            shutil.copy(tmp / "bad.mp4", watch / "old.mp4")  # present at start: not "new"

            polls = []

            def fake_sleep(_):
                polls.append(1)
                if len(polls) == 1:
                    shutil.copy(tmp / "bad.mp4", watch / "new.mp4")
                elif len(polls) == 4:
                    raise KeyboardInterrupt

            with mock.patch("clipfix.cli.time.sleep", fake_sleep):
                self.assertEqual(main(["watch", str(watch), "--out", str(out), "--interval", "0"]), 0)
            self.assertEqual([f.name for f in out.iterdir()], ["new.mp4"])


if __name__ == "__main__":
    unittest.main()
