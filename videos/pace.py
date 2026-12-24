"""Lists how each sentence of a rendered video is paced: the gap before it, its
speed, the pause at each comma, and anything out of place.

    <vidpipe's python> videos/pace.py SLUG...     (e.g. how-spawn-works)

Reads what the last render left in vidpipe's work folder.
"""

import json
import sys

from faster_whisper import WhisperModel
from vidpipe.shared.config import load_settings
from vidpipe.shared.paths import work_root
from vidpipe.tts import audio

import voice


def main():
    settings = load_settings()
    model = WhisperModel(settings.tts.check.model, device="cpu", compute_type="int8", cpu_threads=6)
    for slug in sys.argv[1:]:
        folder = work_root() / slug
        track, rate = audio.read_pcm((folder / "narration.wav").read_bytes())
        manifest = json.loads((folder / "manifest.json").read_text(encoding="utf-8"))
        print(f"== {slug}, {manifest['voice']}, {manifest['total_s']} s")
        ended = 0
        for scene in manifest["scenes"]:
            for sentence in scene["sentences"]:
                start = sentence["start"]
                part = track[int(start * rate): int(sentence["end"] * rate)]
                said, (commas, stray, skipped, wpm) = voice.listen(model, audio.write_pcm(part, rate), sentence["text"])
                _, begin, end = voice.quiet_runs(part, rate)
                pauses = " ".join(f"{b - a:.2f}" for a, b in commas)
                print(f"{start:6.2f} gap {start + begin - ended:.2f}  {wpm:3.0f} wpm  commas [{pauses}]  {sentence['text']}")
                for a, b in stray:
                    print(f"         STRAY {b - a:.2f} s at {start + a:.2f}")
                for at in skipped:
                    print(f"         NO PAUSE at the comma at {start + at:.2f}")
                if [voice.plain(w) for w in said.split()] != [voice.plain(w) for w in sentence["text"].split()]:
                    print(f"         HEARD {said}")
                ended = start + end


if __name__ == "__main__":
    main()
