"""Record the default speaker through WASAPI loopback.

This is the audio half of the real NVDA acceptance test. It needs the
`soundcard` package (`python -m pip install soundcard`). The recorder writes a
16-bit PCM WAV and prints one JSON object with peak/RMS/non_silent metadata.
"""

from __future__ import annotations

import argparse
import json
import wave

import numpy as np
import soundcard as sc


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True)
    parser.add_argument("--seconds", type=float, default=120.0)
    parser.add_argument("--samplerate", type=int, default=48000)
    parser.add_argument("--channels", type=int, default=2)
    args = parser.parse_args()

    speaker = sc.default_speaker()
    loopback = sc.get_microphone(id=speaker.name, include_loopback=True)
    frames = int(round(args.samplerate * args.seconds))
    with loopback.recorder(
        samplerate=args.samplerate, channels=args.channels
    ) as recorder:
        data = recorder.record(numframes=frames)

    data = np.asarray(data, dtype=np.float32)
    if data.ndim == 1:
        data = data[:, None]
    peak = float(np.max(np.abs(data))) if data.size else 0.0
    rms = (
        float(np.sqrt(np.mean(np.square(data, dtype=np.float64))))
        if data.size
        else 0.0
    )
    pcm = np.clip(data, -1.0, 1.0)
    pcm = np.round(pcm * 32767.0).astype(np.int16)

    with wave.open(args.out, "wb") as wav:
        wav.setnchannels(pcm.shape[1])
        wav.setsampwidth(2)
        wav.setframerate(args.samplerate)
        wav.writeframes(pcm.tobytes())

    print(
        json.dumps(
            {
                "speaker": speaker.name,
                "samplerate": args.samplerate,
                "seconds": args.seconds,
                "frames": int(pcm.shape[0]),
                "channels": int(pcm.shape[1]),
                "peak": peak,
                "rms": rms,
                "non_silent": peak >= 1e-4,
                "out": args.out,
            },
            ensure_ascii=False,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
