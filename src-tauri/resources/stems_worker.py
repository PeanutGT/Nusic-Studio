"""Stem separation for Nusic Studio (milestone E5). Runs with ACE-Step's own Python (for torch),
with the demucs add-on folder first on PYTHONPATH (installed by the app, see studio/stems.rs).

    <ace-python> stems_worker.py --in source.wav --out DIR [--model htdemucs] [--device auto|cuda|cpu]

Writes DIR/<stem>.wav (32-bit float, 48 kHz, stereo) for drums, bass, other, vocals.
Events on stdout, one JSON object per line:
    phase {name, pct}      name: loading_model | separating | writing
    result {files, device, model, samplerate, elapsed_s}
    error {code, message}
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

_OUT = sys.stdout
sys.stdout = sys.stderr  # keep the event stream clean of library prints
OUT_RATE = 48_000
MIN_FREE_GB = 1.5  # measured peak on an RTX 3050 4 GB: about 0.9 GB for htdemucs


def emit(event: str, **fields) -> None:
    _OUT.write(json.dumps({"event": event, **fields}) + "\n")
    _OUT.flush()


def pick_device(want: str, torch) -> str:
    if want in ("cpu", "cuda"):
        return want if want == "cpu" or torch.cuda.is_available() else "cpu"
    if not torch.cuda.is_available():
        return "cpu"
    free, _total = torch.cuda.mem_get_info()
    return "cuda" if free / 1024**3 >= MIN_FREE_GB else "cpu"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--in", dest="src", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--model", default="htdemucs")
    ap.add_argument("--device", default="auto")
    a = ap.parse_args()
    t0 = time.time()
    try:
        import torch
        import julius
        import demucs.api as dapi
        from demucs.audio import save_audio
    except ImportError as exc:
        emit("error", code="stems_missing", message=f"{exc.__class__.__name__}: {exc}")
        return 2
    device = pick_device(a.device, torch)
    emit("phase", name="loading_model", pct=0.02)
    try:
        progress = {"done": 0}

        def on_chunk(d: dict) -> None:
            if d.get("state") != "end":
                return
            total = max(1, int(d.get("audio_length") or 1))
            models = max(1, int(d.get("models") or 1))
            frac = (int(d.get("model_idx_in_bag") or 0) + min(1.0, (int(d.get("segment_offset") or 0) + 1) / total)) / models
            pct = 0.05 + 0.85 * min(1.0, frac)
            if pct - progress["done"] >= 0.02:
                progress["done"] = pct
                emit("phase", name="separating", pct=round(pct, 3))

        sep = dapi.Separator(model=a.model, device=device, callback=on_chunk)
        emit("phase", name="separating", pct=0.05)
        _orig, stems = sep.separate_audio_file(Path(a.src))
    except Exception as exc:  # noqa: BLE001
        msg = f"{exc.__class__.__name__}: {exc}"
        code = "oom" if "out of memory" in msg.lower() else "separate"
        emit("error", code=code, message=msg)
        return 1
    emit("phase", name="writing", pct=0.92)
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    files = {}
    for name, wav in stems.items():
        wav = wav.detach().cpu().float()
        if sep.samplerate != OUT_RATE:
            wav = julius.resample_frac(wav, sep.samplerate, OUT_RATE)
        path = out / f"{name}.wav"
        save_audio(wav, path, OUT_RATE, clip="none", as_float=True, bits_per_sample=32)
        files[name] = path.name
    emit("result", files=files, device=device, model=a.model, samplerate=OUT_RATE, elapsed_s=round(time.time() - t0, 1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
