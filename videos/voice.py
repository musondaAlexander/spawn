"""Runs vidpipe for Spawn's videos, with a narrator that keeps to punctuation.

    <vidpipe's python> videos/voice.py render FILE --json    (any vidpipe command)

vidpipe keeps the first take in which every word is heard. This compares
several takes and keeps the best paced: a pause at each comma, none where
there is no punctuation, and an unhurried speed. Then it evens out what is
left: short pauses at commas are lengthened, stray ones shortened, and a
hurried sentence is slowed a little. Pauses between sentences are longer than
vidpipe's own. Every scene also gets the same colour range. vidpipe itself and its settings are not changed.
"""

import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from difflib import SequenceMatcher

import numpy as np
import vidpipe.shared.config as config
from vidpipe.compose.video import Format
from vidpipe.tts import audio
from vidpipe.tts.cache import TakeNote
from vidpipe.tts.check import TakeReview, hints_for, missing_words, pcm_16k
from vidpipe.tts.narrate import Narrator

NARRATION = {"narration": {"sentence_gap_s": 0.55, "scene_pad_s": 1.0}}
TAG = "+spawn-pace-1"  # part of the audio cache's key: change it when the rules here change
TAKES = 6
COMMA = (0.22, 0.45)  # seconds: a pause at a comma is brought within this
STRAY = (0.22, 0.10)  # a pause elsewhere longer than the first is cut to the second
WPM = (130, 195)
# Sentences where one known take is best: (its number, how to say it or None).
# Without these, "SSH" loses its first letter and the other has no comma.
AGAIN = {
    "SSH often needs an open port or a VPN, but Spawn works through a home router as it is.":
        (0, "S.S.H. often needs an open port or a VPN, but Spawn works through a home router as it is."),
    "Claude checks its own key, then lists the computers and says which are online.": (12, None),
}
QUIET_DB = -22  # under the speech level: a pause


def plain(word):
    return re.sub(r"[^a-z0-9]", "", word.lower())


def quiet_runs(samples, rate):
    """(start, end) in seconds of each quiet stretch inside the sentence."""
    levels = audio.frame_levels_db(samples, rate)
    quiet = levels < audio.speech_level_db(levels) + QUIET_DB
    loud = np.nonzero(~quiet)[0]
    runs, start = [], None
    for i in range(loud[0], loud[-1] + 1):
        if quiet[i] and start is None:
            start = i
        elif not quiet[i] and start is not None:
            runs.append((start / 100, i / 100))
            start = None
    return runs, loud[0] / 100, (loud[-1] + 1) / 100


def listen(model, wav, text):
    """What was heard, and the pace: the pauses at commas, those elsewhere, commas with none (as the time
    the next word starts), and words per minute."""
    samples, rate = audio.read_pcm(wav)
    runs, begin, end = quiet_runs(samples, rate)
    segments = model.transcribe(pcm_16k(wav), language="en", beam_size=5, word_timestamps=True,
                                condition_on_previous_text=False, hotwords=" ".join(hints_for(text)) or None)[0]
    heard = [w for s in segments for w in s.words]
    want = text.split()
    match = SequenceMatcher(None, [plain(w) for w in want], [plain(w.word) for w in heard], autojunk=False)
    at = {a + k: heard[b + k] for a, b, n in match.get_matching_blocks() for k in range(n)}
    commas, skipped, used = [], [], set()
    for i, word in enumerate(want[:-1]):
        if not word.endswith((",", ";", ":")):
            continue
        near = at[i].end if i in at else at[i + 1].start if i + 1 in at else None
        if near is None:
            continue
        # The recogniser's times are rough: take the longest quiet stretch close by.
        close = [r for r in runs if r not in used and r[0] < near + 0.35 and r[1] > near - 0.3]
        best = max(close, key=lambda r: r[1] - r[0], default=None)
        if best and best[1] - best[0] >= 0.05:
            commas.append(best)
            used.add(best)
        else:
            skipped.append(near)
    stray = [r for r in runs if r not in used and r[1] - r[0] > STRAY[0]]
    said = " ".join(w.word.strip() for w in heard)
    return said, (commas, stray, skipped, len(want) / (end - begin) * 60)


def faults(pace):
    commas, stray, skipped, wpm = pace
    return (2 * len(skipped) + sum(0.5 for a, b in commas if b - a < 0.12)
            + sum(1 + 2 * (b - a) for a, b in stray)
            + max(0, wpm - WPM[1]) / 15 + max(0, WPM[0] - wpm) / 15)


def even_out(wav, pace):
    """Sets the length of each pause, by cutting or adding silence in its middle."""
    commas, stray, _, wpm = pace
    samples, rate = audio.read_pcm(wav)
    wanted = [(r, min(max(r[1] - r[0], COMMA[0]), COMMA[1])) for r in commas]
    wanted += [(r, STRAY[1]) for r in stray]
    fade = round(0.008 * rate)
    out, position = [], 0
    for (start, end), length in sorted(wanted):
        middle, change = round((start + end) / 2 * rate), length - (end - start)
        if abs(change) < 0.01:
            continue
        cut = max(0, round(-change * rate / 2))
        left = samples[position: middle - cut].copy()
        left[-fade:] *= np.linspace(1, 0, min(fade, left.size), dtype=np.float32)
        out += [left, np.zeros(max(0, round(change * rate)), dtype=np.float32)]
        position = middle + cut
        samples[position: position + fade] *= np.linspace(0, 1, fade, dtype=np.float32)
    wav = audio.write_pcm(np.concatenate([*out, samples[position:]]), rate)
    if wpm > WPM[1]:
        tempo = max(0.85, WPM[1] / wpm)
        wav = subprocess.run(
            ["ffmpeg", "-loglevel", "error", "-i", "pipe:0", "-af", f"atempo={tempo:.3f}",
             "-f", "s16le", "-ac", "1", "-ar", str(rate), "pipe:1"], input=wav, capture_output=True, check=True).stdout
        wav = audio.write_pcm(np.frombuffer(wav, dtype="<i2").astype(np.float32) / 32768, rate)
    return wav


def best_take(self, text, spoken, voice):
    # The recogniser writes American spelling.
    forms = list(dict.fromkeys([text, spoken, text.replace("licence", "license")]))
    model = self.checker.transcriber._load()
    first, say = AGAIN.get(text, (0, None))
    spoken = say or spoken
    takes = 1 if text in AGAIN else TAKES
    best = None
    # The next take is made on the graphics card while this one is listened to.
    with ThreadPoolExecutor(1) as maker:
        def make(take):
            return maker.submit(self.engine.synthesize, spoken, voice, seed=self.tts.seed + first + take)

        coming = make(0)
        for take in range(takes):
            wav = coming.result()
            audio.check_wav(wav)
            if take + 1 < takes:
                coming = make(take + 1)
            said, pace = listen(model, wav, text)
            review = TakeReview(missing_words(forms, said), audio.end_level_db(wav) > self.checker.cut_off_db)
            score = 3 * len(review.missing) + 2 * review.cut_off + faults(pace)
            if best is None or score < best[0]:
                best = score, wav, review, pace
            if score < 0.3:
                break
    _, wav, review, pace = best
    return even_out(wav, pace), TakeNote(take + 1, review.missing, review.cut_off)


def speak(self, sentences, voice, original=Narrator.speak):
    base = self.checker.identity
    done = []
    for text in sentences:
        self.checker.identity = base + TAG + (f"-{AGAIN[text]}" if text in AGAIN else "")
        done += original(self, [text], voice)
    self.checker.identity = base
    return done


def one_colour_range(self, original=Format._fit_filter):
    # Recorded pages are JPEGs, in the full range; left so, the cards after
    # them come out pale.
    return original(self).replace(":force_original_aspect_ratio", ":out_range=tv:force_original_aspect_ratio", 1)


if __name__ == "__main__":
    saved = config._user_overrides
    config._user_overrides = lambda: config._deep_merge(saved(), NARRATION)
    Format._fit_filter = one_colour_range
    Narrator._best_take, Narrator.speak = best_take, speak
    from vidpipe.cli import app

    app()
