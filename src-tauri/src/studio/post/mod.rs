//! Post-processing, loudness and the automatic quality check (milestone A3), ported from
//! the music-studio skill v3.7 `postprocess.py`. Pure Rust: no ffmpeg needed.

pub mod analyze;
pub mod audio;
pub mod automation;
pub mod dynamics;
pub mod effects;
pub mod eq;
pub mod metronome;
pub mod musical;
pub mod ops;
pub mod onsets;
pub mod spectrogram;
