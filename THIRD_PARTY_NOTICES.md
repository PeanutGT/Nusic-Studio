# Third-party notices

Nusic Studio's own license (see LICENSE) does not apply to the components below,
which keep their original licenses.

## Vendored source (src-tauri/resources/transcribe/)

- **basic-pitch** (Spotify AB, Copyright 2022, Apache License 2.0), via the PyTorch
  port https://github.com/gudgud96/basic-pitch-torch (commit 19459054).
  Used in `basic_pitch.py`. Licence text: https://www.apache.org/licenses/LICENSE-2.0
  Modified: MIDI and sonification code removed.
- **ADTOF-pytorch** (https://github.com/xavriley/ADTOF-pytorch, commit 85c192e7) of ADTOF by
  Mickaël Zehren (https://github.com/MZehren/ADTOF). Used in `adtof.py`. The ADTOF
  models and dataset are CC BY-NC-SA 4.0 (non-commercial, share-alike). Check the
  upstream code licence before any redistribution.
- `ace_worker.py` and `resources/defaults/` come from the NutsSkills music-studio skill
  (also by PeanutGT, Apache-2.0).

## Vendored source (src-tauri/resources/finesep/)

- **Music-Source-Separation-Training** by Roman Solovyev (ZFTurbo), Copyright (c) 2024,
  MIT License (`LICENSE-MSST`), https://github.com/ZFTurbo/Music-Source-Separation-Training
  commit 629c103b. Used in `attend.py`, `bs_roformer.py`, `mel_band_roformer.py`, `mdx23c.py`.
  Modified: imports point at the package; beartype, librosa's mel filter bank and
  `utils.model_utils.prefer_target_instrument` are replaced by `_compat.py`.
- **rotary-embedding-torch 0.3.5** by Phil Wang, Copyright (c) 2021, MIT License
  (`LICENSE-rotary-embedding-torch`), https://github.com/lucidrains/rotary-embedding-torch.
  Used verbatim in `rotary_embedding_torch.py`.

## Linked libraries

- **LAME** (via the `mp3lame-encoder` crate), LGPL-2.0, statically linked for mp3 export.
  Not covered by the Nusic Studio license restrictions. Its source is available upstream; it may be replaced with another build under LGPL terms.
- Other Rust and npm dependencies are MIT, Apache-2.0, BSD or MPL-2.0; see each
  package's own license (`Cargo.lock`, `package-lock.json`).

## Downloaded at runtime (not distributed with the app)

ACE-Step 1.5, stem separation models (demucs; the BS-RoFormer SW, MDX23C DrumSep and
Mel-RoFormer karaoke checkpoints of the finer separation, whose authors publish no licence),
basic-pitch / ADTOF / Transkun weights. Each keeps its own license.
