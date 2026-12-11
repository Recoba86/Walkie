"""Prints the tap's RMS per 100 ms so a sparse or gated capture is visible."""

import struct
import sys

path = sys.argv[1]
with open(path, "rb") as f:
    data = f.read()
body = data[data.find(b"data") + 8:]
n = len(body) // 4
samples = struct.unpack("<%df" % n, body[: n * 4])
step = 1600  # 100 ms at 16 kHz
print("%s: %d samples" % (path, n))
for i in range(0, n, step):
    chunk = samples[i : i + step]
    rms = (sum(s * s for s in chunk) / len(chunk)) ** 0.5
    print("%6.1f s  %6.4f  %s" % (i / 16000.0, rms, "#" * int(min(rms, 0.2) * 300)))
