"""Finer stem separation for Nusic Studio (milestone E6g). Runs with ACE-Step's own Python (torch,
einops, numpy, pyyaml) and the E5 stem add-on folder first on PYTHONPATH (demucs and julius).

    <ace-python> finesep_worker.py --in input.f32 --sr 48000 --out DIR --arch ARCH --model NAME
                                   [--ckpt FILE --config FILE] [--device auto|cuda|cpu]

ARCH is demucs (NAME = a demucs model, e.g. htdemucs_6s), bs_roformer, mel_roformer or mdx23c
(ZFTurbo Music-Source-Separation-Training checkpoints + their yaml config; the model code is
vendored in resources/finesep/). Audio goes both ways as raw interleaved stereo float32
little-endian at the input rate: DIR/<stem>.f32, as long as the input. A model trained for one
target (karaoke: lead vocals) also writes the complement (input − target) under the config's
other instrument name, so the run's stems add up to its input.

Events on stdout, one JSON object per line:
    phase {name, pct}      name: loading_model | separating | writing
    result {files, device, model, samplerate, frames, elapsed_s}
    error {code, message}
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

import numpy as np

_OUT = sys.stdout
sys.stdout = sys.stderr  # keep the event stream clean of library prints
sys.path.insert(0, str(Path(__file__).resolve().parent))
# Free VRAM wanted for the GPU (RoFormers with batch 1 and fp16 autocast; checked on the device).
MIN_FREE_GB = {"demucs": 1.5, "bs_roformer": 2.0, "mel_roformer": 2.0, "mdx23c": 2.0}
ARCHS = tuple(MIN_FREE_GB)


def emit(event: str, **fields) -> None:
    _OUT.write(json.dumps({"event": event, **fields}) + "\n")
    _OUT.flush()


class JobError(Exception):
    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


# ---- raw float32 audio ----

def read_f32(path: str) -> np.ndarray:
    """Interleaved stereo float32 → (2, n)."""
    data = np.fromfile(path, dtype="<f4")
    if data.size % 2:
        raise JobError("input", f"{path}: odd number of samples for stereo")
    return np.ascontiguousarray(data.reshape(-1, 2).T)


def write_f32(path: Path, audio: np.ndarray) -> None:
    np.ascontiguousarray(np.asarray(audio, dtype="<f4").T).tofile(str(path))


def fit_length(audio: np.ndarray, n: int) -> np.ndarray:
    """Trim or zero-pad the last axis to n samples."""
    if audio.shape[-1] >= n:
        return audio[..., :n]
    pad = [(0, 0)] * (audio.ndim - 1) + [(0, n - audio.shape[-1])]
    return np.pad(audio, pad)


# ---- chunked inference (ZFTurbo `demix`, generic mode, in numpy) ----

def fade_window(size: int, fade: int) -> np.ndarray:
    w = np.ones(size, dtype=np.float32)
    if fade > 0:
        w[:fade] = np.linspace(0, 1, fade, dtype=np.float32)
        w[-fade:] = np.linspace(1, 0, fade, dtype=np.float32)
    return w


def demix(mix: np.ndarray, chunk: int, overlap: int, batch: int, run, progress=None) -> np.ndarray:
    """Overlapping chunks with linear fades (a tenth of a chunk), reflect-padded at both ends,
    averaged by the summed windows. `run(x)` maps (B, C, chunk) to (B, S, C, chunk).
    Returns (S, C, n)."""
    chunk, overlap = int(chunk), max(1, int(overlap))
    n = mix.shape[-1]
    fade = chunk // 10
    step = max(1, chunk // overlap)
    border = chunk - step
    padded = n > 2 * border and border > 0
    if padded:
        mix = np.pad(mix, ((0, 0), (border, border)), mode="reflect")
    total = mix.shape[-1]
    base = fade_window(chunk, fade)
    result = None
    counter = np.zeros(total, dtype=np.float32)
    starts = list(range(0, total, step))
    for b0 in range(0, len(starts), max(1, batch)):
        group = starts[b0 : b0 + max(1, batch)]
        parts = []
        for s in group:
            part = mix[:, s : s + chunk]
            length = part.shape[-1]
            if length < chunk:
                mode = "reflect" if length > chunk // 2 else "constant"
                part = np.pad(part, ((0, 0), (0, chunk - length)), mode=mode)
            parts.append(part)
        out = np.asarray(run(np.stack(parts)), dtype=np.float32)
        if result is None:
            result = np.zeros((out.shape[1],) + mix.shape, dtype=np.float32)
        for j, s in enumerate(group):
            length = min(chunk, total - s)
            w = base.copy()
            if fade and s == 0:
                w[:fade] = 1
            if fade and s + step >= total:
                w[-fade:] = 1
            result[..., s : s + length] += out[j, ..., :length] * w[:length]
            counter[s : s + length] += w[:length]
        if progress:
            progress(min(1.0, (group[-1] + step) / total))
    est = result / np.maximum(counter, 1e-8)
    if padded:
        est = est[..., border:-border]
    return np.nan_to_num(est)


def stem_names(config) -> tuple[list[str], str | None]:
    """The instruments the model outputs, and the complement's name for a one-target model."""
    from finesep._compat import prefer_target_instrument

    out = prefer_target_instrument(config)
    others = [i for i in config.training.instruments if i not in out]
    complement = others[0] if len(out) == 1 and len(others) == 1 else None
    return list(out), complement


def pick_device(want: str, torch, arch: str) -> str:
    if want in ("cpu", "cuda"):
        return want if want == "cpu" or torch.cuda.is_available() else "cpu"
    if not torch.cuda.is_available():
        return "cpu"
    free, _total = torch.cuda.mem_get_info()
    return "cuda" if free / 1024**3 >= MIN_FREE_GB[arch] else "cpu"


def resample(x: np.ndarray, src: int, dst: int) -> np.ndarray:
    if src == dst:
        return x
    import julius
    import torch

    return julius.resample_frac(torch.from_numpy(np.ascontiguousarray(x)), src, dst).numpy()


def build_model(arch: str, config):
    if arch == "bs_roformer":
        from finesep.bs_roformer import BSRoformer
        return BSRoformer(**config.model)
    if arch == "mel_roformer":
        from finesep.mel_band_roformer import MelBandRoformer
        return MelBandRoformer(**config.model)
    from finesep.mdx23c import TFC_TDF_net
    return TFC_TDF_net(config)


def run_msst(a, mix: np.ndarray, torch, device: str) -> tuple[dict, int]:
    from finesep._compat import load_config

    if not (a.ckpt and Path(a.ckpt).is_file() and a.config and Path(a.config).is_file()):
        raise JobError("model_missing", f"checkpoint or config not found: {a.ckpt} / {a.config}")
    config = load_config(a.config)
    model_sr = int(config.audio.get("sample_rate", 44100))
    model = build_model(a.arch, config)
    state = torch.load(a.ckpt, map_location="cpu", weights_only=False)
    if isinstance(state, dict) and "state_dict" in state:
        state = state["state_dict"]
    model.load_state_dict(state)
    model.to(device).eval()
    names, complement = stem_names(config)
    x = resample(mix, a.sr, model_sr)
    chunk = int(config.inference.get("chunk_size", config.audio.chunk_size))
    overlap = int(config.inference.get("num_overlap", 2))
    emit("phase", name="separating", pct=0.05)
    done = {"pct": 0.05}

    def progress(frac: float) -> None:
        pct = 0.05 + 0.85 * frac
        if pct - done["pct"] >= 0.02:
            done["pct"] = pct
            emit("phase", name="separating", pct=round(pct, 3))

    def run(batch: np.ndarray) -> np.ndarray:
        with torch.no_grad(), torch.autocast(device_type="cuda", enabled=device == "cuda"):
            y = model(torch.from_numpy(batch).to(device)).float()
        if y.ndim == 3:  # one stem: (B, C, T)
            y = y.unsqueeze(1)
        return y.cpu().numpy()

    est = demix(x, chunk, overlap, 1, run, progress)
    stems = {name: est[i] for i, name in enumerate(names)}
    if complement:
        stems[complement] = x - est[0]
    return stems, model_sr


def run_demucs(a, mix: np.ndarray, torch, device: str) -> tuple[dict, int]:
    import demucs.api as dapi

    done = {"pct": 0.05}

    def on_chunk(d: dict) -> None:
        if d.get("state") != "end":
            return
        total = max(1, int(d.get("audio_length") or 1))
        models = max(1, int(d.get("models") or 1))
        frac = (int(d.get("model_idx_in_bag") or 0) + min(1.0, (int(d.get("segment_offset") or 0) + 1) / total)) / models
        pct = 0.05 + 0.85 * min(1.0, frac)
        if pct - done["pct"] >= 0.02:
            done["pct"] = pct
            emit("phase", name="separating", pct=round(pct, 3))

    sep = dapi.Separator(model=a.model, device=device, callback=on_chunk)
    emit("phase", name="separating", pct=0.05)
    _orig, stems = sep.separate_tensor(torch.from_numpy(mix), a.sr)
    return {k: v.detach().cpu().float().numpy() for k, v in stems.items()}, sep.samplerate


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--in", dest="src", required=True)
    ap.add_argument("--sr", type=int, required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--arch", required=True, choices=ARCHS)
    ap.add_argument("--model", required=True)
    ap.add_argument("--ckpt")
    ap.add_argument("--config")
    ap.add_argument("--device", default="auto")
    a = ap.parse_args()
    t0 = time.time()
    try:
        import torch
        import julius  # noqa: F401  (from the E5 stem add-on; resampling)
        if a.arch == "demucs":
            import demucs.api  # noqa: F401
    except ImportError as exc:
        emit("error", code="stems_missing", message=f"{exc.__class__.__name__}: {exc}")
        return 2
    try:
        mix = read_f32(a.src)
        n = mix.shape[-1]
        device = pick_device(a.device, torch, a.arch)
        emit("phase", name="loading_model", pct=0.02)
        run = run_demucs if a.arch == "demucs" else run_msst
        stems, model_sr = run(a, mix, torch, device)
        emit("phase", name="writing", pct=0.92)
        out = Path(a.out)
        out.mkdir(parents=True, exist_ok=True)
        files = {}
        for name, wav in stems.items():
            safe = "".join(c if c.isalnum() or c in "-_" else "_" for c in name.lower())
            path = out / f"{safe}.f32"
            write_f32(path, fit_length(resample(np.asarray(wav, dtype=np.float32), model_sr, a.sr), n))
            files[name] = path.name
    except JobError as exc:
        emit("error", code=exc.code, message=str(exc))
        return 1
    except Exception as exc:  # noqa: BLE001
        msg = f"{exc.__class__.__name__}: {exc}"
        emit("error", code="oom" if "out of memory" in msg.lower() else "separate", message=msg)
        return 1
    emit("result", files=files, device=device, model=a.model, samplerate=a.sr, frames=n, elapsed_s=round(time.time() - t0, 1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
