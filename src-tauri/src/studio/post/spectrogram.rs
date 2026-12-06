//! Spectrogram (milestone E6a): how the energy of a track spreads over frequency and time.
//!
//! The editor draws it in place of the waveform. It is computed from the preview file the editor
//! is playing (the edit or the master), so the picture is of exactly what is heard.
//!
//! Each column covers an equal slice of the track and holds the mean power of the Hann-windowed
//! FFTs that fall in that slice; a row takes its strongest bin (so a tone reads its level whatever
//! the row's width); rows are log-spaced from `F_MIN` to the top of the audio band.
//! Levels are dBFS (a full-scale sine reads 0 dB) mapped linearly from `DB_FLOOR` (byte 0) to
//! 0 dB (byte 255), so a byte reads back to a level and two tracks can be compared.

use super::audio::Audio;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

pub const FFT: usize = 4096;
pub const ROWS: usize = 256;
pub const F_MIN: f64 = 30.0;
pub const F_TOP: f64 = 20_000.0;
pub const DB_FLOOR: f64 = -100.0;
pub const COLS_RANGE: (usize, usize) = (16, 4096);
/// FFTs averaged into one column at most: long tracks spread them over the slice.
const MAX_WINDOWS_PER_COL: usize = 8;

#[derive(Debug, Clone, Serialize)]
pub struct Spectrogram {
    pub cols: usize,
    pub rows: usize,
    pub f_min: f64,
    pub f_max: f64,
    pub db_floor: f64,
    pub duration: f64,
    /// `cols * rows` levels, column by column, row 0 = lowest frequency; base64.
    pub data: String,
}

/// Frequency at the centre of row `r` (log axis).
pub fn row_hz(r: f64, rows: usize, f_min: f64, f_max: f64) -> f64 {
    f_min * (f_max / f_min).powf((r + 0.5) / rows as f64)
}

/// How one row reads the FFT: the strongest bin inside its band, or, when the band is narrower than a
/// bin (low rows), the magnitude interpolated at the row's centre.
#[derive(Debug, Clone, Copy)]
enum Pick {
    Bins(usize, usize),
    Lerp(usize, f32),
}

fn picks(sr: u32, f_max: f64) -> Vec<Pick> {
    let df = sr as f64 / FFT as f64;
    let edge = |r: f64| F_MIN * (f_max / F_MIN).powf(r / ROWS as f64);
    (0..ROWS)
        .map(|r| {
            let (lo, hi) = ((edge(r as f64) / df).ceil() as usize, (edge(r as f64 + 1.0) / df).floor() as usize);
            if hi >= lo {
                Pick::Bins(lo, hi.min(FFT / 2))
            } else {
                let k = row_hz(r as f64, ROWS, F_MIN, f_max) / df;
                Pick::Lerp((k.floor() as usize).min(FFT / 2 - 1), k.fract() as f32)
            }
        })
        .collect()
}

/// Levels (dBFS) of `cols` columns × `ROWS` rows. Pure: the tests read it directly.
pub fn levels(a: &Audio, cols: usize) -> (Vec<f32>, f64) {
    let cols = cols.clamp(COLS_RANGE.0, COLS_RANGE.1);
    let f_max = F_TOP.min(a.sr as f64 / 2.0);
    let mono = a.mono();
    let n = mono.len();
    let win: Vec<f32> = (0..FFT).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / FFT as f64).cos()) as f32).collect();
    // |X| of a full-scale sine through this window is sum(w)/2.
    let full = (win.iter().map(|w| *w as f64).sum::<f64>() / 2.0).powi(2);
    let picks = picks(a.sr.max(1), f_max);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);

    let column = |c: usize, buf: &mut Vec<Complex<f32>>, scratch: &mut Vec<Complex<f32>>, out: &mut [f32]| {
        let (s0, s1) = (c * n / cols, ((c + 1) * n / cols).max(c * n / cols + 1));
        let span = s1 - s0;
        let windows = (span / (FFT / 2)).clamp(1, MAX_WINDOWS_PER_COL);
        let mut power = vec![0f64; ROWS];
        for w in 0..windows {
            // window centred in its share of the column
            let centre = s0 + (2 * w + 1) * span / (2 * windows);
            let first = centre as isize - (FFT / 2) as isize;
            for (i, b) in buf.iter_mut().enumerate() {
                let j = first + i as isize;
                let s = if j >= 0 && (j as usize) < n { mono[j as usize] } else { 0.0 };
                *b = Complex::new(s * win[i], 0.0);
            }
            fft.process_with_scratch(buf, scratch);
            for (r, p) in picks.iter().enumerate() {
                let m2 = match *p {
                    Pick::Bins(lo, hi) => buf[lo..=hi].iter().map(|z| z.norm_sqr()).fold(0.0, f32::max),
                    Pick::Lerp(k, t) => {
                        let m = buf[k].norm() * (1.0 - t) + buf[k + 1].norm() * t;
                        m * m
                    }
                };
                power[r] += m2 as f64;
            }
        }
        for (o, p) in out.iter_mut().zip(&power) {
            let rel = p / windows as f64 / full;
            *o = if rel > 0.0 { (10.0 * rel.log10()).max(DB_FLOOR) as f32 } else { DB_FLOOR as f32 };
        }
    };

    let mut out = vec![0f32; cols * ROWS];
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(8);
    let per = cols.div_ceil(threads);
    std::thread::scope(|s| {
        for (ci, chunk) in out.chunks_mut(per * ROWS).enumerate() {
            let column = &column;
            let fft = fft.clone();
            s.spawn(move || {
                let mut buf = vec![Complex::new(0.0, 0.0); FFT];
                let mut scratch = vec![Complex::new(0.0, 0.0); fft.get_inplace_scratch_len()];
                for (k, col) in chunk.chunks_mut(ROWS).enumerate() {
                    column(ci * per + k, &mut buf, &mut scratch, col);
                }
            });
        }
    });
    (out, f_max)
}

/// The spectrogram of `a` as sent to the editor.
pub fn spectrogram(a: &Audio, cols: usize) -> Spectrogram {
    let cols = cols.clamp(COLS_RANGE.0, COLS_RANGE.1);
    let (lv, f_max) = levels(a, cols);
    let bytes: Vec<u8> = lv.iter().map(|d| ((1.0 - *d as f64 / DB_FLOOR) * 255.0).round().clamp(0.0, 255.0) as u8).collect();
    Spectrogram { cols, rows: ROWS, f_min: F_MIN, f_max, db_floor: DB_FLOOR, duration: a.seconds(), data: base64(&bytes) }
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            s.push(if i <= c.len() { A[(v >> shift & 63) as usize] as char } else { '=' });
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, amp: f32, secs: f64, sr: u32) -> Audio {
        let frames = (0..(secs * sr as f64) as usize)
            .map(|i| {
                let v = amp * (std::f64::consts::TAU * hz * i as f64 / sr as f64).sin() as f32;
                [v, v]
            })
            .collect();
        Audio { sr, frames }
    }

    fn row_of(hz: f64, f_max: f64) -> usize {
        ((hz / F_MIN).ln() / (f_max / F_MIN).ln() * ROWS as f64).floor() as usize
    }

    #[test]
    fn a_full_scale_sine_reads_0_db_in_its_row_and_little_elsewhere() {
        let (lv, f_max) = levels(&sine(1000.0, 1.0, 2.0, 48_000), 32);
        let r = row_of(1000.0, f_max);
        let col = &lv[10 * ROWS..11 * ROWS];
        let top = (r.saturating_sub(1)..=r + 1).map(|i| col[i]).fold(f32::MIN, f32::max);
        assert!(top > -1.5 && top < 0.5, "sine row reads {top} dB");
        let (lo, hi) = (col[row_of(100.0, f_max)], col[row_of(8000.0, f_max)]);
        assert!(lo < -60.0 && hi < -60.0, "leak {lo} {hi}");
    }

    #[test]
    fn levels_follow_amplitude_and_low_rows_interpolate() {
        let (lv, f_max) = levels(&sine(60.0, 0.1, 2.0, 48_000), 32);
        let r = row_of(60.0, f_max);
        let top = (r.saturating_sub(2)..=r + 2).map(|i| lv[10 * ROWS + i]).fold(f32::MIN, f32::max);
        assert!((top + 20.0).abs() < 1.5, "-20 dBFS sine at 60 Hz reads {top} dB");
    }

    #[test]
    fn columns_follow_time() {
        // silence then a tone: the left half is at the floor, the right half is not
        let mut a = sine(440.0, 0.5, 2.0, 48_000);
        a.frames[..48_000].fill([0.0, 0.0]);
        let (lv, f_max) = levels(&a, 20);
        let r = row_of(440.0, f_max);
        assert_eq!(lv[3 * ROWS + r], DB_FLOOR as f32);
        assert!(lv[16 * ROWS + r] > -12.0);
    }

    #[test]
    fn output_is_sized_encoded_and_clamped() {
        let s = spectrogram(&sine(440.0, 0.5, 0.05, 44_100), 1);
        assert_eq!((s.cols, s.rows, s.f_max), (COLS_RANGE.0, ROWS, 20_000.0));
        assert_eq!(s.data.len(), (COLS_RANGE.0 * ROWS).div_ceil(3) * 4);
        let low = spectrogram(&sine(440.0, 0.5, 1.0, 16_000), 64);
        assert_eq!(low.f_max, 8000.0, "the top row stops at Nyquist");
    }

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[255, 0, 128]), "/wCA");
    }
}
