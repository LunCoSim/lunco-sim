#!/usr/bin/env python3
"""check_film.py on made-up takes: a lamp that blinks, a steady take, a moving camera and a cut."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_film  # noqa: E402

W, H, RATE = 960, 540, 30
RNG = np.random.default_rng(7)


def ground(w, h):
    """Smooth noise in several sizes, so that motion can be measured."""
    out = np.full((h, w), 70.0)
    for cell, high in ((120, 30), (30, 20), (8, 12)):
        n = RNG.uniform(-1, 1, (h // cell + 2, w // cell + 2))
        out += high * np.kron(n, np.ones((cell, cell)))[:h, :w]
    return out


def film(folder, name, frames):
    path = Path(folder) / f"{name}.mp4"
    raw = np.clip(np.stack(frames), 0, 255).astype(np.uint8).tobytes()
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{W}x{H}", "-r",
                    str(RATE), "-i", "-", "-c:v", "libx264", "-crf", "14", "-pix_fmt", "yuv420p", str(path)],
                   input=raw, check=True)
    return path


class CheckFilm(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.wide = ground(W + 400, H)

    @classmethod
    def tearDownClass(cls):
        cls.folder.cleanup()

    def pan(self, count, step=3):
        return [self.wide[:, i * step:i * step + W].copy() for i in range(count)]

    def found(self, name, frames, **options):
        return check_film.check(film(self.folder.name, name, frames), **options)[0]

    def test_a_lamp_that_blinks_for_one_picture_is_found_where_it_is(self):
        frames = self.pan(60)
        frames[31][300:324, 600:624] += 60
        found = self.found("blink", frames)
        self.assertEqual(len(found), 1, found)
        self.assertEqual((found[0]["picture"], found[0]["lasted"]), (31, 1))
        self.assertLess(np.hypot(found[0]["at"][0] - 612, found[0]["at"][1] - 312), 20)

    def test_a_blink_of_three_pictures_is_found_once(self):
        frames = self.pan(60)
        for i in (20, 21, 22):
            frames[i][100:140, 200:240] -= 40
        found = self.found("three", frames, within=3)
        self.assertEqual(len(found), 1, found)
        self.assertEqual((found[0]["picture"], found[0]["lasted"]), (20, 3))

    def test_a_blink_beside_the_border_of_two_parts_of_the_film_is_found(self):
        frames = self.pan(60, step=0)
        frames[30][300:324, 600:624] += 60
        keep, check_film.CHUNK_S = check_film.CHUNK_S, 1.0
        try:
            found = self.found("border", frames)
        finally:
            check_film.CHUNK_S = keep
        self.assertEqual([e["picture"] for e in found], [30])

    def test_ground_that_moves_at_two_speeds_gives_nothing(self):
        frames = self.pan(40)
        for i, f in enumerate(frames):
            f[270:] = self.wide[270:, i * 5:i * 5 + W]
        self.assertEqual(self.found("parallax", frames, within=3), [])

    def test_steady_moving_and_cut_takes_give_nothing(self):
        other = ground(W, H)
        self.assertEqual(self.found("still", self.pan(40, step=0)), [])
        self.assertEqual(self.found("pan", self.pan(60)), [])
        self.assertEqual(self.found("cut", self.pan(30) + [other] * 30, within=3), [])
        lamp = self.pan(40, step=0)
        for f in lamp[20:]:
            f[300:324, 600:624] += 60
        self.assertEqual(self.found("switched_on", lamp), [])


if __name__ == "__main__":
    unittest.main()
