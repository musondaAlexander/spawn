"""The promo video's sound, made from nothing but sums, so it is our own:

    python videos/promo/music.py

120 beats a minute in A minor; its hits and effects sit on the cuts of
film.html. Writes target/promo/music.wav.
"""

from pathlib import Path

import numpy as np
from scipy.io import wavfile
from scipy.signal import butter, fftconvolve, sosfilt

OUT = Path(__file__).resolve().parents[2] / "target/promo/music.wav"
SR, LENGTH = 48_000, 44.0
N = int(SR * LENGTH)
rng = np.random.default_rng(813542116)
dry, wet, pumped = (np.zeros((N, 2)) for _ in range(3))


def hz(note):
    return 440 * 2 ** ((note - 69) / 12)


def at(seconds):
    return np.arange(int(SR * seconds)) / SR


def add(bus, start, sound, gain=1.0, pan=0.0):
    first = int(start * SR)
    sound = sound[: max(0, N - first)]
    angle = (pan + 1) * np.pi / 4
    bus[first : first + len(sound)] += gain * sound[:, None] * np.array([np.cos(angle), np.sin(angle)]) * 1.414


def band(kind, edge, sound, order=2):
    return sosfilt(butter(order, edge, kind, fs=SR, output="sos"), sound, axis=0)


def pluck(note, long=0.9, bright=1.0):
    t = at(long)
    f = hz(note)
    body = np.sin(2 * np.pi * f * t + bright * 2.2 * np.exp(-t * 14) * np.sin(2 * np.pi * 2 * f * t))
    return body * np.exp(-t * 5.5) * np.minimum(1, t * 400)


def saws(notes, long, cut):
    t = at(long)
    sides = []
    for side in range(2):
        total = np.zeros(len(t))
        for note in notes:
            for off in (-0.11, -0.04, 0.05, 0.12):
                total += 2 * ((hz(note + off * (1 if side else -1)) * t + rng.random()) % 1) - 1
        sides.append(band("lowpass", cut, total, 2) / (4 * len(notes)) ** 0.5)
    shape = np.minimum(1, t / 0.08) * np.minimum(1, (long - t) / 0.12)
    return np.stack(sides, 1) * shape[:, None]


def noise_sweep(long, low, high, rise=True):
    """A rush of air, whose colour climbs or falls."""
    t = at(long)
    sound, steps = rng.standard_normal(len(t)), 24
    total = np.zeros(len(t))
    for n in range(steps):
        k = n / (steps - 1)
        edge = low * (high / low) ** (k if rise else 1 - k)
        window = np.clip(1 - np.abs(t / long * (steps - 1) - n), 0, 1)
        total += band("bandpass", [edge * 0.6, min(edge * 1.5, 20_000)], sound) * window
    return total


def whoosh(peak, before=0.45, after=0.35, gain=0.3, pan=0.5):
    """Passes by: loudest at `peak`."""
    a, b = noise_sweep(before, 250, 5200), noise_sweep(after, 300, 5200, rise=False)
    a *= np.linspace(0, 1, len(a)) ** 2.6
    b *= np.linspace(1, 0, len(b)) ** 2
    add(wet, peak - before, a, gain, -pan)
    add(wet, peak, b, gain, pan)


def kick(gain=1.0):
    t = at(0.42)
    return gain * np.sin(2 * np.pi * (46 * t + 118 / 32 * (1 - np.exp(-t * 32)))) * np.exp(-t * 8.5) + gain * 0.25 * rng.standard_normal(len(t)) * np.exp(-t * 320)


def clap():
    t = at(0.28)
    shape = sum(np.where(t >= d, np.exp(-(t - d) * (90 if d < 0.02 else 17)), 0) for d in (0, 0.011, 0.023))
    return band("bandpass", [900, 6500], rng.standard_normal(len(t))) * shape


def hat(long=0.05):
    t = at(long * 4)
    return band("highpass", 7800, rng.standard_normal(len(t))) * np.exp(-t / long * 1.6)


def click():
    t = at(0.07)
    return np.sin(2 * np.pi * 1900 * t) * np.exp(-t * 130) + 0.6 * np.sin(2 * np.pi * 420 * t) * np.exp(-t * 70)


def boom(long=2.0):
    t = at(long)
    return np.sin(2 * np.pi * (38 * t + 60 / 7 * (1 - np.exp(-t * 7)))) * np.exp(-t * 2.4)


# ------------------------------------------------------------- the harmony
CHORDS = [(57, 60, 64, 67), (53, 57, 60, 64), (48, 55, 60, 64), (55, 59, 62, 69)]  # Am7 Fmaj7 C Gadd9
QUIET = 18.85, 19.5  # Stop was pressed: nothing plays


def chord(t):
    return CHORDS[int(t // 2) % 4]


for bar in range(22):
    start = bar * 2.0
    if start >= 42:
        break
    loud = 0.10 if start < 4 else 0.15 if start < 10 else 0.2 if not 32 <= start < 36 else 0.14
    cut = 700 if start < 4 else 1500 if start < 10 else 2600 if not 32 <= start < 36 else 900
    sound = saws(chord(start), 2.1, cut)
    if start == 40:
        sound *= np.linspace(1, 0, len(sound))[:, None]
    first = int(start * SR)
    sound = sound[: N - first]
    pumped[first : first + len(sound)] += sound * loud

# ---------------------------------------------------------------- the code
MELODY = [69, 72, 76, 74, 76, 79, 76, 79, 84]  # one note for each digit
for n, note in enumerate(MELODY):
    add(wet, n * 0.25, pluck(note, 1.2), 0.34, (n % 3 - 1) * 0.5)
    add(dry, n * 0.25, kick(0.5), 0.45)
    add(wet, 6.2 + n * 0.125, pluck(note + 12, 0.6), 0.2, (n % 3 - 1) * 0.5)
    add(wet, 40.0 + n * 0.125, pluck(note, 1.4), 0.26, (n % 3 - 1) * 0.5)

# ------------------------------------------------------------- the rhythm
beats = []
for step in range(int(LENGTH * 8)):  # sixteenths
    t = step / 8
    if t < 3.5 or t >= 39.5 or QUIET[0] <= t < QUIET[1]:
        continue
    full, light = t >= 10, 32 <= t < 36
    if step % 4 == 0 and not (light and step % 8):
        beats.append(t)
        add(dry, t, kick(), 0.62)
    if step % 8 == 4 and full and not light:
        add(wet, t, clap(), 0.2)
    if step % 4 == 2 and t >= 6:
        add(dry, t, hat(0.06), 0.1, 0.2)
    elif full and not light:
        add(dry, t, hat(0.022), 0.05 + 0.03 * (step % 2 == 0), -0.3)
    root = chord(t)[0] - 24
    if t >= 4 and not light and step % 4 != 0:
        u = at(0.13)
        low = np.sin(2 * np.pi * hz(root + 12) * u) + 0.35 * band("lowpass", 700, 2 * ((hz(root + 12) * u) % 1) - 1)
        add(pumped, t, low * np.exp(-u * 7) * np.minimum(1, u * 300) * np.minimum(1, (0.13 - u) * 100), 0.3)
    if full and not 16 <= t < 18.85:
        tones = chord(t)
        pick = [0, 2, 1, 3, 2, 3, 1, 2][step % 8]
        add(wet, t, pluck(tones[pick] + 12 + 12 * (step % 16 > 11), 0.5, 0.7), 0.075 if light else 0.095, 0.55 * (-1) ** step)

# ------------------------------------------------------------- the effects
for peak, gain, pan in ((3.3, 0.32, 0.1), (5.9, 0.26, 0.2), (8.25, 0.34, 0.8), (10.1, 0.34, -0.8), (13.65, 0.5, 0.0), (17.6, 0.2, 0.4), (20.9, 0.18, 0.8), (24.1, 0.4, 0.1), (28.1, 0.34, -0.3), (32.15, 0.42, 0.0), (36.2, 0.45, -0.4), (37.8, 0.34, 0.9), (39.1, 0.4, -0.9)):
    whoosh(peak, gain=gain, pan=pan)
for t in (7.75, 9.5, 16.25, 18.6, 20.18, 21.2, 35.75):
    add(dry, t, click(), 0.34)
for t, gain in ((3.55, 0.5), (10.0, 0.5), (13.75, 0.75), (19.5, 0.6), (36.0, 0.75), (39.5, 0.8)):
    add(dry, t, boom(), gain)
for n in range(12):
    add(dry, 24.5 + n * 0.09, click() * rng.uniform(0.6, 1), 0.13, rng.uniform(-0.3, 0.3))
for n in range(14):  # the gauges fill
    add(wet, 10.45 + n * 0.07, pluck(81 + [0, 3, 7, 10][n % 4] + 12 * (n // 7), 0.35, 0.3), 0.05, (-1) ** n * 0.7)
for t, note in ((16.4, 84), (21.3, 79), (22.85, 88), (29.5, 76), (30.75, 84), (34.25, 72)):
    add(wet, t, pluck(note, 0.7), 0.2)
t = at(0.42)  # their screen goes dark
add(wet, 18.72, np.sin(2 * np.pi * (1500 / 7) * (1 - np.exp(-t * 7))) * np.exp(-t * 5), 0.34)
rise = noise_sweep(1.6, 300, 7000)
add(wet, 34.4, rise * np.linspace(0, 1, len(rise)) ** 2.4, 0.3)
rise = noise_sweep(0.5, 300, 7000)
add(wet, 19.0, rise * np.linspace(0, 1, len(rise)) ** 2, 0.25)

# ----------------------------------------------------------------- the mix
duck = np.ones(N)  # everything held gives way to the kick
for beat in beats:
    first, u = int(beat * SR), at(0.45)[: N - int(beat * SR)]
    duck[first : first + len(u)] = np.minimum(duck[first : first + len(u)], 0.28 + 0.72 * np.clip(u / 0.34, 0, 1) ** 1.4)
ramp = int(0.03 * SR)
hush = np.ones(N)
a, b = (int(q * SR) for q in QUIET)
hush[a - ramp : a], hush[a:b], hush[b : b + 480] = np.linspace(1, 0, ramp), 0, np.linspace(0, 1, 480)
pumped *= (duck * hush)[:, None]
pumped = band("highpass", 35, pumped)
room_t = at(1.5)
room = rng.standard_normal((len(room_t), 2)) * np.exp(-room_t * 4.6)[:, None]
room = band("highpass", 350, band("lowpass", 7500, room))
room /= np.sqrt((room**2).sum(0))
echo = np.zeros_like(wet)
for n, gain in ((1, 0.3), (2, 0.14)):
    far = int(n * 0.375 * SR)
    echo[far:] += gain * (wet[:-far, ::-1] if n % 2 else wet[:-far])
space = np.stack([fftconvolve(wet[:, c] + 0.5 * pumped[:, c], room[:, c])[:N] for c in range(2)], 1)
mix = dry + wet + echo + pumped + 0.24 * space
mix = np.tanh(mix * 0.85)
fade = int(1.2 * SR)
mix[-fade:] *= (np.linspace(1, 0, fade) ** 1.5)[:, None]
mix *= 0.75 / np.abs(mix).max()
wavfile.write(OUT, SR, (mix * 32767).astype(np.int16))
print(OUT, f"{len(mix) / SR:.1f} s, rms {20 * np.log10(np.sqrt((mix**2).mean())):.1f} dB")
