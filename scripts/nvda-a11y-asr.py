"""Transcribe a loopback WAV for the NVDA acceptance evidence.

This is optional and intentionally separate from the smoke test: it needs
`faster-whisper` plus a model download. The smoke test proves that NVDA emitted
real speaker audio; this helper makes the spoken words machine-searchable.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path


DEFAULT_PROMPT = (
    "Y901 无障碍验收 保存（Ctrl+S） 已保存 1 次 启用同步 复选框 未选中 "
    "已选中 切换按钮 已按下 未按下 音量 滑块 0.50 0.75 0.80 "
    "重试次数 编辑框 42 43 44 备注 可编辑文本 待办事项 列表 优先级 "
    "组合框 告警统计 表格 设置 树视图 配置 网络"
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--wav", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--model", default="large-v3-turbo")
    parser.add_argument("--device", default="cuda")
    parser.add_argument("--compute-type", default="float16")
    parser.add_argument("--prompt", default=DEFAULT_PROMPT)
    args = parser.parse_args()

    try:
        from faster_whisper import WhisperModel
    except ImportError:
        print(
            "faster-whisper is not installed: "
            "python -m pip install faster-whisper",
            file=sys.stderr,
        )
        return 2

    model = WhisperModel(
        args.model,
        device=args.device,
        compute_type=args.compute_type,
    )
    segments, info = model.transcribe(
        args.wav,
        language="zh",
        task="transcribe",
        beam_size=5,
        best_of=5,
        temperature=0.0,
        vad_filter=True,
        vad_parameters={"min_silence_duration_ms": 220, "speech_pad_ms": 120},
        condition_on_previous_text=False,
        initial_prompt=args.prompt,
        word_timestamps=False,
    )
    rows = [
        {
            "start": round(segment.start, 3),
            "end": round(segment.end, 3),
            "text": segment.text.strip(),
            "avg_logprob": round(segment.avg_logprob, 3),
            "no_speech_prob": round(segment.no_speech_prob, 3),
        }
        for segment in segments
    ]
    payload = {
        "model": args.model,
        "device": args.device,
        "compute_type": args.compute_type,
        "language": info.language,
        "language_probability": info.language_probability,
        "duration": info.duration,
        "segments": rows,
    }
    Path(args.out).write_text(
        json.dumps(payload, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    print(f"WROTE {args.out} segments={len(rows)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
