"""Small stand-ins so the vendored ZFTurbo models need only torch, einops and numpy (all in
ACE-Step's environment): a no-op `beartype`, librosa's mel filter bank in numpy, the one helper
the MDX23C model takes from `utils.model_utils`, and the config loader (yaml → attribute dict;
the configs use `!!python/tuple`)."""
from __future__ import annotations

from typing import Callable, List, Optional, Tuple  # noqa: F401  (re-exported for the models)

import numpy as np


def beartype(fn):
    """The models only use beartype to check argument types; inference does not need it."""
    return fn


def prefer_target_instrument(config) -> list:
    """utils.model_utils.prefer_target_instrument: the target alone when the config names one."""
    target = getattr(config.training, "target_instrument", None)
    return [target] if target else list(config.training.instruments)


# ---- librosa.filters.mel (Slaney mel scale, Slaney area normalisation: librosa's defaults) ----

def hz_to_mel(f):
    f = np.asanyarray(f, dtype=np.float64)
    f_sp = 200.0 / 3
    mels = f / f_sp
    min_log_hz = 1000.0
    min_log_mel = min_log_hz / f_sp
    logstep = np.log(6.4) / 27.0
    return np.where(f >= min_log_hz, min_log_mel + np.log(np.maximum(f, 1e-10) / min_log_hz) / logstep, mels)


def mel_to_hz(m):
    m = np.asanyarray(m, dtype=np.float64)
    f_sp = 200.0 / 3
    freqs = f_sp * m
    min_log_hz = 1000.0
    min_log_mel = min_log_hz / f_sp
    logstep = np.log(6.4) / 27.0
    return np.where(m >= min_log_mel, min_log_hz * np.exp(logstep * (m - min_log_mel)), freqs)


class filters:  # noqa: N801  (mirrors `from librosa import filters`)
    @staticmethod
    def mel(*, sr: float, n_fft: int, n_mels: int = 128, fmin: float = 0.0, fmax: Optional[float] = None) -> np.ndarray:
        fmax = sr / 2.0 if fmax is None else fmax
        fftfreqs = np.fft.rfftfreq(n=n_fft, d=1.0 / sr)
        mel_f = mel_to_hz(np.linspace(hz_to_mel(fmin), hz_to_mel(fmax), n_mels + 2))
        fdiff = np.diff(mel_f)
        ramps = np.subtract.outer(mel_f, fftfreqs)
        weights = np.zeros((n_mels, len(fftfreqs)))
        for i in range(n_mels):
            lower = -ramps[i] / fdiff[i]
            upper = ramps[i + 2] / fdiff[i + 1]
            weights[i] = np.maximum(0, np.minimum(lower, upper))
        enorm = 2.0 / (mel_f[2 : n_mels + 2] - mel_f[:n_mels])
        weights *= enorm[:, np.newaxis]
        return weights.astype(np.float32)


# ---- config ----

class Config(dict):
    """A dict whose keys read as attributes, nested (what ml_collections.ConfigDict gives the models)."""

    def __getattr__(self, name):
        try:
            return self[name]
        except KeyError as exc:
            raise AttributeError(name) from exc

    def __setattr__(self, name, value):
        self[name] = value

    @classmethod
    def wrap(cls, value):
        if isinstance(value, dict):
            return cls({k: cls.wrap(v) for k, v in value.items()})
        if isinstance(value, list):
            return [cls.wrap(v) for v in value]
        return value


def load_config(path: str) -> Config:
    import yaml

    class Loader(yaml.SafeLoader):
        pass

    Loader.add_constructor("tag:yaml.org,2002:python/tuple", lambda ld, node: tuple(ld.construct_sequence(node)))
    with open(path, encoding="utf-8") as f:
        return Config.wrap(yaml.load(f, Loader=Loader))  # noqa: S506  (SafeLoader + tuples only)
