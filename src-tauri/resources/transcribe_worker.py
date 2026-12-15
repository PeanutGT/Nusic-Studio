"""Audio to MIDI for Nusic Studio (milestone E7). Runs with ACE-Step's own Python (for torch,
numpy, scipy and soundfile), with the transcription add-on folder (nnAudio) first on PYTHONPATH.
The models live in `resources/transcribe/` next to this file; their weights are downloaded into
`--models` on first use and checked against a SHA-256.

    <ace-python> transcribe_worker.py --job '{"key": "piano.transkun", "stem": "piano",
        "model": "transkun", "path": "piano.flac"}' --job ... --out DIR --models DIR [--device auto|cuda|cpu]

One --job per (stem, transcriber) result (E7d: a stem may have several, to compare). A job has
`key` (the notes file name without .json), `stem`, `model` and `path`, and for basic-pitch
optionally `min_freq` / `max_freq` (Hz; Rust's stem-kind table sets them, e.g. bass, voice).
Models: adtof (drums: a kit, or one DrumSep kit piece — Rust keeps that piece's class),
basic-pitch (any pitched stem), transkun (piano, the add-on's `transkun` package with its own
weights). Onset detection for kit pieces runs in Rust, not here.
Writes DIR/<key>.json: {stem, model, drums, notes: [{pitch, start, end, velocity}]} (seconds).
Events on stdout, one JSON object per line:
    phase {name, pct}      name: loading_model | transcribing
    result {files, models, device, elapsed_s}
    error {code, message}
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import sys
import time
import urllib.request
from pathlib import Path

_OUT = sys.stdout
sys.stdout = sys.stderr  # keep the event stream clean of library prints
sys.path.insert(0, str(Path(__file__).resolve().parent / "transcribe"))
MIN_FREE_GB = 1.5  # measured peak on an RTX 3050 4 GB: about 1.0 GB (basic-pitch, CUDA context included)

WEIGHTS = {
    "basic-pitch": (
        "https://raw.githubusercontent.com/gudgud96/basic-pitch-torch/19459054e0f621dfa7ed0824bc3fd264688d2436/assets/basic_pitch_pytorch_icassp_2022.pth",
        "a509ca583bd1828dd67247f6ef0d6a27a6f037cc6e817e38fad7975b3de95873",
    ),
    "adtof": (
        "https://raw.githubusercontent.com/xavriley/ADTOF-pytorch/85c192e78f716ea0b111cc8a5ee4a8f6a3a4f8a9/src/adtof_pytorch/data/adtof_frame_rnn_pytorch_weights.pth",
        "1bc986e596ec47ba0b44916f87cd4a39f0b2bec23596df3fb5d0e87749217320",
    ),
}
MODELS = ("adtof", "basic-pitch", "transkun")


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


def weights(models: Path, name: str) -> str:
    url, sha = WEIGHTS[name]
    path = models / f"{name}.pth"
    if path.is_file() and hashlib.sha256(path.read_bytes()).hexdigest() == sha:
        return str(path)
    models.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".part")
    with urllib.request.urlopen(url, timeout=60) as r:
        data = r.read()
    if hashlib.sha256(data).hexdigest() != sha:
        raise RuntimeError(f"the {name} weights downloaded from {url} do not match their checksum")
    tmp.write_bytes(data)
    tmp.replace(path)
    return str(path)


def load_transkun(device: str):
    """Transkun 2.0 from the add-on folder. Its modules import pretty_midi and mir_eval for MIDI
    writing and evaluation only; empty stand-ins keep ACE-Step's environment free of them."""
    import importlib.util
    import types

    for name in ("pretty_midi", "mir_eval"):
        try:
            __import__(name)
        except ImportError:
            sys.modules[name] = types.ModuleType(name)
    import moduleconf
    import torch

    root = Path(importlib.util.find_spec("transkun").submodule_search_locations[0]) / "pretrained"
    conf = moduleconf.parseFromFile(str(root / "2.0.conf"))
    model = conf["Model"].module.TransKun(conf=conf["Model"].config)
    ck = torch.load(str(root / "2.0.pt"), map_location="cpu")
    model.load_state_dict(ck.get("best_state_dict", ck.get("state_dict")), strict=False)
    return model.eval().to(device)


def transkun_notes(model, path: str, device: str):
    """Stereo at the model's rate → [(start_s, end_s, pitch, velocity)]; pedal events dropped."""
    import torch

    x = load_audio(path, int(model.fs), mono=False)
    with torch.no_grad():
        notes = model.transcribe(torch.from_numpy(x).to(device))
    return [(float(n.start), float(n.end), int(n.pitch), int(n.velocity)) for n in notes if n.pitch > 0]


def load_mono(path: str, sr: int):
    return load_audio(path, sr, mono=True)


def load_audio(path: str, sr: int, mono: bool):
    import numpy as np
    import soundfile as sf
    from scipy.signal import resample_poly

    x, file_sr = sf.read(path, dtype="float32", always_2d=True)
    if mono:
        x = x.mean(axis=1)
    if file_sr != sr:
        g = math.gcd(int(file_sr), sr)
        x = resample_poly(x, sr // g, int(file_sr) // g, axis=0).astype(np.float32)
    return np.ascontiguousarray(x)


def velocity(amplitude: float) -> int:
    return max(1, min(127, int(round(127 * amplitude))))


def parse_job(text: str) -> dict:
    job = json.loads(text)
    for field in ("key", "stem", "model", "path"):
        if not isinstance(job.get(field), str) or not job[field]:
            raise ValueError(f"job without {field}: {text}")
    if job["model"] not in MODELS:
        raise ValueError(f"unknown model {job['model']!r}")
    if any(c in job["key"] for c in "/\\"):
        raise ValueError(f"bad key {job['key']!r}")
    return job


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--job", action="append", required=True, help="JSON: key, stem, model, path[, min_freq, max_freq]")
    ap.add_argument("--out", required=True)
    ap.add_argument("--models", required=True)
    ap.add_argument("--device", default="auto")
    a = ap.parse_args()
    t0 = time.time()
    try:
        jobs = [parse_job(j) for j in a.job]
    except ValueError as exc:
        emit("error", code="bad_job", message=str(exc))
        return 2
    try:
        import torch
        import basic_pitch
        import adtof
    except ImportError as exc:
        emit("error", code="transcribe_missing", message=f"{exc.__class__.__name__}: {exc}")
        return 2
    device = pick_device(a.device, torch)
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    loaded: dict = {}
    files, models = {}, {}
    try:
        for i, job in enumerate(jobs):
            model, path = job["model"], job["path"]
            if model not in loaded:
                emit("phase", name="loading_model", pct=round(0.02 + 0.9 * i / len(jobs), 3))
                if model == "transkun":
                    loaded[model] = load_transkun(device)
                else:
                    loaded[model] = {"adtof": adtof, "basic-pitch": basic_pitch}[model].load_model(weights(Path(a.models), model), device)
            emit("phase", name="transcribing", pct=round(0.05 + 0.9 * i / len(jobs), 3))
            if model == "transkun":
                notes = [{"pitch": p, "start": round(s, 4), "end": round(e, 4), "velocity": max(1, min(127, v))} for s, e, p, v in sorted(transkun_notes(loaded[model], path, device))]
            elif model == "adtof":
                hits = adtof.transcribe(loaded[model], load_mono(path, 44_100), device)
                notes = [{"pitch": k, "start": round(t, 4), "end": round(t + 0.1, 4), "velocity": velocity(0.3 + 0.7 * act)} for t, k, act in hits]
            else:
                ev = basic_pitch.transcribe(loaded[model], load_mono(path, basic_pitch.AUDIO_SAMPLE_RATE), device, min_freq=job.get("min_freq"), max_freq=job.get("max_freq"))
                notes = [{"pitch": p, "start": round(s, 4), "end": round(e, 4), "velocity": velocity(amp)} for s, e, p, amp in sorted(ev)]
            key = job["key"]
            (out / f"{key}.json").write_text(json.dumps({"stem": job["stem"], "model": model, "drums": model == "adtof", "notes": notes}), encoding="utf-8")
            files[key], models[key] = f"{key}.json", model
    except Exception as exc:  # noqa: BLE001
        msg = f"{exc.__class__.__name__}: {exc}"
        code = "oom" if "out of memory" in msg.lower() else "transcribe"
        emit("error", code=code, message=msg)
        return 1
    emit("result", files=files, models=models, device=device, elapsed_s=round(time.time() - t0, 1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
