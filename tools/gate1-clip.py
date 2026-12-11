"""Cuts the rendered SAPI speech into Gate 1's clips.

A clip is exactly N seconds long: 0.3 s of silence, the speech needed to fill it
and 0.3 s of silence. The leading silence is there because the capture stream
opens a few tens of milliseconds after the process starts, so the very beginning
of playback may not reach the microphone; the trailing silence keeps the last
word clear of the stop. If the rendered speech is shorter than N, it loops.
"""

import struct
import sys
import wave

LEAD = 0.3
TRAIL = 0.3


def main() -> None:
    src, dst, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
    with wave.open(src, "rb") as w:
        if w.getnchannels() != 1 or w.getsampwidth() != 2:
            raise SystemExit("expected mono 16-bit PCM")
        rate = w.getframerate()
        raw = w.readframes(w.getnframes())
    samples = list(struct.unpack("<%dh" % (len(raw) // 2), raw))

    need = int(round((seconds - LEAD - TRAIL) * rate))
    if need <= len(samples):
        speech = samples[:need]
        looped = 1
    else:
        reps = -(-need // len(samples))
        speech = (samples * reps)[:need]
        looped = reps

    body = [0] * int(LEAD * rate) + speech + [0] * int(TRAIL * rate)
    with wave.open(dst, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(struct.pack("<%dh" % len(body), *body))
    print(
        "%s: %.2f s at %d Hz (%d frames), speech %s %d time(s)"
        % (dst, len(body) / rate, rate, len(body), "looped" if looped > 1 else "cut", looped)
    )


if __name__ == "__main__":
    main()
