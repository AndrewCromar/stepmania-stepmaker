"""End-to-end tests on synthesised songs whose timing is known exactly.

    python3 -m unittest discover tests
"""
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np

SR = 44100
SCRIPT = Path(__file__).resolve().parent.parent / "stepmaker.py"


def burst(length, decay, make):
    t = np.arange(int(length * SR)) / SR
    return make(t) * np.exp(-t * decay)


def synth(bpm, start, seconds, swing=False, drift=0.0):
    """Drums and chords. Returns audio and the true time of every beat."""
    rng = np.random.default_rng(1)
    kick = burst(0.18, 18, lambda t: 0.9 * np.sin(2 * np.pi * (50 * t + 2 * (1 - np.exp(-t * 30)))))
    snare = burst(0.14, 28, lambda t: 0.5 * rng.normal(size=len(t)))
    hat = burst(0.04, 90, lambda t: 0.2 * np.diff(rng.normal(size=len(t) + 1)))
    chords = [(220, 262, 330), (175, 220, 262), (262, 330, 392), (196, 247, 294)]
    out = np.zeros(int((seconds + 1) * SR))
    n = int((seconds - start - 2) * bpm / 60) // 4 * 4
    when = lambda b: start + b * 60 / bpm + drift * np.sin(2 * np.pi * b / n)

    def put(beat, sound):
        a = int(round(when(beat) * SR))
        out[a:a + len(sound)] += sound[:len(out) - a]

    for b in range(n):
        measure, quiet = b // 4, (b // 4) % 16 < 4
        if b % 2 == 0 or not quiet:
            put(b, kick * (1 if b % 4 == 0 else 0.75))
        if b % 4 in (1, 3) and not quiet:
            put(b, snare)
        for f in (1 / 3, 2 / 3) if swing else (0.25, 0.5, 0.75):
            put(b + f, hat)
        if b % 4 == 0:
            for hz in chords[measure % 4]:
                put(b, burst(240 / bpm, 3, lambda t: 0.12 * sum(np.sin(2 * np.pi * hz * k * t) / k for k in (1, 2, 3))
                             * np.minimum(1, t * 200)))
    return 0.5 * out / np.abs(out).max(), when(np.arange(n))


class Chart:
    def __init__(self, path):
        text = path.read_text(encoding="utf-8")
        self.tag = lambda k: re.search(rf"^#{k}:(.*?);$", text, re.M)[1]
        self.bpms = [tuple(map(float, p.split("="))) for p in self.tag("BPMS").split(",")]
        self.levels = {}
        for block in re.findall(r"#NOTES:(.*?)\n;", text, re.S):
            part = block.split(":")
            self.levels[part[2].strip()] = [m.split() for m in part[5].split(",")]

    def time(self, beat):
        t = -float(self.tag("OFFSET"))
        for i, (b, v) in enumerate(self.bpms):
            end = self.bpms[i + 1][0] if i + 1 < len(self.bpms) else float("inf")
            if beat > b:
                t += (min(beat, end) - b) * 60 / v
        return t


class StepmakerTest(unittest.TestCase):
    def make(self, *flags, name="Some Band - A Song", ext="wav", tags=(), **song):
        audio, beats = synth(**song)
        src = self.dir / f"{name}.{ext}"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(SR), "-ac", "1", "-i", "-", *tags, str(src)],
                       input=audio.astype(np.float32).tobytes(), check=True)
        self.out = subprocess.run([sys.executable, str(SCRIPT), str(src), "-o", str(self.dir / "pack"), *flags],
                                  capture_output=True, text=True)
        self.assertEqual(self.out.returncode, 0, self.out.stdout + self.out.stderr)
        return Chart(next((self.dir / "pack").glob("*/song.sm"))), beats

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def check(self, chart, beats, worst_ms):
        mine = np.array([chart.time(b) for b in range(len(beats))])
        mine = mine[(mine >= beats[0] - 0.05) & (mine <= beats[-1])]
        self.assertGreater(len(mine), 0.85 * len(beats))
        error = np.abs(mine[:, None] - beats).min(axis=1) * 1000
        self.assertLess(error.max(), worst_ms)
        self.assertEqual(list(chart.levels), ["Beginner", "Easy", "Medium", "Hard", "Challenge"])
        for level, measures in chart.levels.items():
            held, steps = [False] * 4, 0
            for rows in measures:
                self.assertIn(len(rows), (4, 8, 12, 16))
                for row in rows:
                    self.assertRegex(row, r"^[0-3]{4}$")
                    self.assertLessEqual(sum(c in "12" for c in row), 2, level)
                    steps += any(c in "12" for c in row)
                    for i, c in enumerate(row):
                        self.assertEqual(c == "3", held[i] and c != "0", f"{level}: broken hold")
                        held[i] = c == "2" or (held[i] and c != "3")
            self.assertFalse(any(held), level)
            self.assertGreater(steps, 20, level)

    def test_steady(self):
        chart, beats = self.make(bpm=128, start=0.37, seconds=60)
        self.check(chart, beats, 5)
        self.assertEqual(chart.bpms, [(0.0, 128.0)])
        first = chart.time(0)
        self.assertLess(np.abs(beats[::4] - first).min(), 0.005, "measure starts on the wrong beat")

    def test_fast_mp3(self):
        self.check(*self.make(bpm=174, start=1.913, seconds=60, ext="mp3"), 5)

    def test_slow_is_not_doubled(self):
        chart, beats = self.make(bpm=93.5, start=0.2, seconds=60)
        self.check(chart, beats, 5)
        self.assertAlmostEqual(chart.bpms[0][1], 93.5, delta=0.1)

    def test_triplets(self):
        chart, beats = self.make(bpm=140, start=0.5, seconds=60, swing=True)
        self.check(chart, beats, 5)
        self.assertTrue(any(len(m) == 12 for m in chart.levels["Challenge"]))

    def test_drifting_tempo(self):
        chart, beats = self.make(bpm=120, start=0.8, seconds=150, drift=0.12)
        self.check(chart, beats, 60)
        self.assertGreater(len(chart.bpms), 1)

    def test_tags_and_rerun(self):
        song = dict(bpm=128, start=0.3, seconds=30, ext="mp3",
                    tags=["-metadata", "title=One: Two; #3", "-metadata", "artist=Band", "-metadata", "genre=Punk"])
        chart, _ = self.make(**song)
        self.assertEqual((chart.tag("TITLE"), chart.tag("GENRE")), (r"One\: Two\; \#3", "Punk"))
        self.make(**song)
        self.assertIn("skip", self.out.stdout)


if __name__ == "__main__":
    unittest.main()
