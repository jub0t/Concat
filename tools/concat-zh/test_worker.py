# SPDX-License-Identifier: AGPL-3.0-or-later
from types import SimpleNamespace as NS
import unittest
import worker as w


def recognition(text, *items):
    return NS(text=text, time_stamps=[NS(text=t, start_time=a, end_time=b) for t, a, b in items])


class Mandarin(unittest.TestCase):
    def test_punctuation_and_mixed_text(self):
        raw = recognition("扬州，AI 3.5版！", ("扬", 0, .2), ("州", .2, .4),
                          ("AI", .5, .7), ("35", .71, 1), ("版", 1, 1.2))
        cues = w.captions(w.aligned(raw, 30, 1.1), 16)
        self.assertEqual(cues[0]["text"], raw.text)
        self.assertEqual((cues[0]["start"], cues[0]["end"]), (30, 31.1))

    def test_no_fabricated_timing(self):
        self.assertEqual(w.aligned(recognition(""), 0, 5), [])
        with self.assertRaises(ValueError):
            w.aligned(recognition("有字无时间"), 0, 5)

    def test_pause_and_monotonicity(self):
        raw = recognition("你好，扬州", ("你", -.1, .3), ("好", .2, .6),
                          ("扬", 1.4, 1.5), ("州", 1.5, 2))
        lines = w.captions(w.aligned(raw, 0, 2), 16)
        self.assertEqual([x["text"] for x in lines], ["你好，", "扬州"])
        self.assertIn("00:00:01,400 --> 00:00:02,000", w.srt(lines))
        self.assertEqual(lines[0]["words"][1]["start"], .3)

    def test_long_text(self):
        text = "第一句。第二句话，慢点说。" * 24 + "\n第三段。"
        chunks = list(w.chunks(text))
        self.assertTrue(all(len(s) <= 86 for s, _ in chunks))
        self.assertEqual("".join(s for s, _ in chunks), text.replace("\n", ""))
        self.assertEqual(chunks[-1][1], .32)

    def test_windows(self):
        import numpy as np
        samples = np.ones(91*16000, dtype="float32")
        samples[27*16000:28*16000] = 0
        spans = list(w.windows(samples))
        self.assertAlmostEqual(spans[0][1]/16000, 27.05)
        self.assertEqual(sum(b-a for a, b in spans), len(samples))
        self.assertEqual([b for _, b in spans[:-1]], [a for a, _ in spans[1:]])

    def test_limits_and_srt_rollover(self):
        text = "扬州老街" * 12
        raw = recognition(text, *((t, i*.1, i*.1+.1) for i, t in enumerate(text)))
        cues = w.captions(w.aligned(raw, 3599.9999, 5), 12)
        self.assertTrue(all(len(c["text"]) <= 12 for c in cues))
        self.assertEqual("".join(c["text"] for c in cues), text)
        self.assertIn("01:00:00,000", w.srt(cues))

    def test_installed_voice_ids(self):
        self.assertEqual(list(w.VOICES), list(range(5100, 5105)))
        self.assertEqual(w.VOICES[5101][0], "Uncle_Fu")


    def test_cer(self):
        from evaluate import normalize, errors
        self.assertEqual(normalize("扬州，ＡＩ 2026！"), "扬州ai2026")
        for text, distance in [("扬州", 0), ("杨州", 1), ("扬州市", 1), ("扬", 1), ("", 2)]:
            self.assertEqual(errors("扬州", text), distance)

    def test_srt_strip(self):
        from evaluate import transcript
        self.assertEqual(transcript(w.ROOT / "samples" / "yangzhou.srt"),
                         "清晨，扬州的老街慢慢醒来。你听，第一班渡船已经靠岸了。")


if __name__ == "__main__":
    unittest.main()
