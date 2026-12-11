"""Reports the level of the 32-bit float tap WAVs, so a silent capture is caught."""

import struct
import sys


def peak_rms(path: str) -> None:
    with open(path, "rb") as f:
        data = f.read()
    i = data.find(b"data")
    header = i + 8
    body = data[header:]
    n = len(body) // 4
    samples = struct.unpack("<%df" % n, body[: n * 4])
    if n == 0:
        print("%s: no samples" % path)
        return
    peak = max(abs(s) for s in samples)
    rms = (sum(s * s for s in samples) / n) ** 0.5
    loud = sum(1 for s in samples if abs(s) > 0.01) / n
    print(
        "%s: %d samples, peak %.4f, rms %.4f, %.1f%% above 0.01"
        % (path, n, peak, rms, loud * 100.0)
    )


for p in sys.argv[1:]:
    peak_rms(p)
