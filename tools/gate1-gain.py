"""Writes a scaled, clipped copy of a float tap WAV as 16-bit PCM.

Used to ask whether the engine fails on the microphone capture because of level
or because of the audio itself: the same samples at 1x, 3x and 8x either decode
or they do not.
"""

import struct
import sys
import wave

src, dst, gain = sys.argv[1], sys.argv[2], float(sys.argv[3])
with open(src, "rb") as f:
    data = f.read()
i = data.find(b"data")
body = data[i + 8 :]
n = len(body) // 4
samples = struct.unpack("<%df" % n, body[: n * 4])

peak_in = max(abs(s) for s in samples) if samples else 0.0
scaled = [max(-32768, min(32767, int(round(s * gain * 32767.0)))) for s in samples]
peak_out = max(abs(s) for s in scaled) if scaled else 0
clipped = sum(1 for s in scaled if abs(s) >= 32767)

with wave.open(dst, "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(16000)
    w.writeframes(struct.pack("<%dh" % len(scaled), *scaled))

print(
    "%s: %d samples, gain x%.1f, peak %.4f -> %d/32767, %d clipped"
    % (dst, len(scaled), gain, peak_in, peak_out, clipped)
)
