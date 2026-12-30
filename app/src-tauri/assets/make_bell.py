#!/usr/bin/env python3
"""Write the two-note bell next to this script, or at the path given as argv[1].

Only the Python standard library is used. The sound is synthesized here and has no outside source.
"""
import math
import struct
import sys
import wave
from pathlib import Path

RATE = 24_000
SECONDS = 0.82


def partials(t, start, frequency, decay, gain):
    if t < start:
        return 0.0
    x = t - start
    attack = min(1.0, x / 0.008)
    body = math.sin(2.0 * math.pi * frequency * x)
    body += 0.34 * math.sin(2.0 * math.pi * frequency * 2.02 * x)
    body += 0.13 * math.sin(2.0 * math.pi * frequency * 2.91 * x)
    return gain * attack * math.exp(-decay * x) * body


def samples():
    count = int(RATE * SECONDS)
    raw = []
    for i in range(count):
        t = i / RATE
        # A soft high note answered by a lower one. The second starts before the first has faded,
        # like two small bells rather than two beeps.
        v = partials(t, 0.0, 880.0, 5.8, 0.72)
        v += partials(t, 0.25, 659.25, 5.1, 0.62)
        # A gentle cosine tail keeps the end at zero, so there is no click.
        tail_start = SECONDS - 0.08
        if t > tail_start:
            v *= 0.5 + 0.5 * math.cos(math.pi * (t - tail_start) / 0.08)
        raw.append(v)
    peak = max(abs(v) for v in raw) or 1.0
    scale = 0.58 / peak
    return [int(max(-1.0, min(1.0, v * scale)) * 32767) for v in raw]


def write(path):
    data = samples()
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(struct.pack("<" + "h" * len(data), *data))


def main():
    target = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).with_name("bell.wav")
    write(target)


if __name__ == "__main__":
    main()
