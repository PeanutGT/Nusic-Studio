//! Mix measurements and suggestions (milestone H4).
//!
//! `measure` renders every audible track of a mix on its own, exactly as it enters the sum (clips,
//! EQ, effects, plugins, automation, gain and balance: `mix::add_track`), and measures:
//! - per track: integrated loudness and the loudest short-term (3 s) loudness (LUFS), sample peak,
//!   and the loudness relative to the whole mix (track LUFS − mix LUFS, LU);
//! - per track and band (`BANDS`): the band's level (dB RMS re full scale, over the whole mix) and
//!   its share of the track's energy;
//! - per pair of tracks and band: the levels of both over the frames where both are active in that
//!   band (`ACTIVE_DB`), and the gap between them (see `Overlap`);
//! - the sum (loudness, short-term max, band levels) and what the export would be (E2's master when
//!   the mix has one, else the sum): loudness, true peak, range and the automatic check (`master::measure`).
//!
//! `suggest` turns the measurements into edits, each with the value it measured and the threshold
//! it crossed. Every edit is an ordinary mix edit (a track's E4 EQ or a track's volume), so the
//! mixer applies it like any other change and its undo takes it back. Rules and thresholds:
//! - `band_overlap`: two tracks each hold ≥ `OVERLAP_SHARE_MIN_PCT` % of their own energy in the
//!   same band, are both active there for ≥ `OVERLAP_MIN_TIME_PCT` % of the mix, and their band
//!   levels are within `OVERLAP_GAP_DB` dB. The quieter track of the two (in that band) gets a cut
//!   there: the sub band (20–60 Hz) a low cut at `SUB_CUT_HZ` (the next step up when one is set),
//!   other bands the EQ bell at the band's centre, lowered by `OVERLAP_GAP_DB` − gap (clamped to
//!   `CUT_DB`); when the bell is in use at another frequency, the low or high shelf instead.
//!   Only the quieter track changes, so the gap can only grow. At most one per band, the
//!   smallest gaps first, `MAX_OVERLAP_HINTS` in all.
//! - `track_quiet`: with ≥ 2 audible tracks, a track more than `QUIET_LU` below the mix gets its
//!   volume raised so it would sit at `QUIET_TARGET_LU` (`gain_for`: the sum changes with it).
//! - `track_loud`: with ≥ 2 audible tracks, a track within `LOUD_LU` of the whole mix gets its volume
//!   lowered so it would sit at `LOUD_TARGET_LU`. Both are clamped to the track volume range.
//! - `sum_peak`: without a master, a sum whose true peak exceeds `SUM_TP_MAX_DB` gets every audible
//!   track lowered by the excess (with a master, its limiter keeps the ceiling).
//!
//! `metric` reads the value a suggestion is about from a new measurement, so the screen (and the
//! tests) can show that it moved the way the suggestion says.

use super::edit;
use super::master::{self, Measure};
use super::mix::{self, Mix, Sources};
use super::post::analyze::{self, round};
use super::post::audio::Audio;
use super::post::eq::{self, EqSettings};
use super::post::ops::MasterStats;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A frequency band, `lo` ≤ f < `hi` (Hz).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Band {
    pub id: &'static str,
    pub lo: f64,
    pub hi: f64,
}

pub const BANDS: [Band; 7] = [
    Band { id: "sub", lo: 20.0, hi: 60.0 },
    Band { id: "bass", lo: 60.0, hi: 120.0 },
    Band { id: "upper_bass", lo: 120.0, hi: 250.0 },
    Band { id: "low_mid", lo: 250.0, hi: 500.0 },
    Band { id: "mid", lo: 500.0, hi: 2000.0 },
    Band { id: "presence", lo: 2000.0, hi: 5000.0 },
    Band { id: "air", lo: 5000.0, hi: 20000.0 },
];
const NB: usize = BANDS.len();

/// Analysis frames: Hann window of `FFT_N` samples (5.9 Hz bins at 48 kHz, fine enough for the
/// 20–60 Hz band), every `FFT_N / 2`.
pub const FFT_N: usize = 8192;
const HOP: usize = FFT_N / 2;
/// A track is active in a band in a frame when the band's level there is at least this (dB RMS).
pub const ACTIVE_DB: f64 = -60.0;
/// Both tracks active in the band for at least this much of the mix's frames (%).
pub const OVERLAP_MIN_TIME_PCT: f64 = 20.0;
/// The band holds at least this much of each track's energy (over those frames, %).
pub const OVERLAP_SHARE_MIN_PCT: f64 = 10.0;
/// Band levels of the two tracks within this many dB: the pair overlaps. Also the gap a cut aims for.
pub const OVERLAP_GAP_DB: f64 = 6.0;
/// Depth of a suggested bell or shelf cut (dB).
pub const CUT_DB: (f64, f64) = (3.0, 6.0);
/// Low cut steps for the sub band (Hz): 40 is E4's 「切除超低頻」.
pub const SUB_CUT_HZ: [f64; 2] = [40.0, 60.0];
pub const MAX_OVERLAP_HINTS: usize = 4;
/// A track more than this below the mix (LU) gets a raise to `QUIET_TARGET_LU`.
pub const QUIET_LU: f64 = -20.0;
pub const QUIET_TARGET_LU: f64 = -16.0;
/// A track within this of the mix (LU) gets lowered to `LOUD_TARGET_LU`.
pub const LOUD_LU: f64 = -1.0;
pub const LOUD_TARGET_LU: f64 = -4.0;
/// Highest true peak of the sum without a master (dBTP), as E2's presets.
pub const SUM_TP_MAX_DB: f64 = -1.0;

/// Mean-square level of each band (and of the whole spectrum) in each analysis frame, both
/// channels averaged; a full-scale sine reads 0.5 (−3 dB) in its band.
#[derive(Debug, Clone, Default)]
pub struct BandFrames {
    pub bands: Vec<[f64; NB]>,
    pub total: Vec<f64>,
}

fn band_of(f: f64) -> Option<usize> {
    BANDS.iter().position(|b| f >= b.lo && f < b.hi)
}

pub fn band_frames(a: &Audio) -> BandFrames {
    let n = a.len();
    let frames = n.div_ceil(HOP);
    let win: Vec<f32> = (0..FFT_N).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / FFT_N as f64).cos()) as f32).collect();
    let sum_w2: f64 = win.iter().map(|w| (*w as f64).powi(2)).sum();
    // Parseval over the positive bins, averaged over the two channels.
    let scale = 2.0 / (FFT_N as f64 * sum_w2) / 2.0;
    let bins: Vec<Option<usize>> = (0..=FFT_N / 2).map(|k| band_of(k as f64 * a.sr as f64 / FFT_N as f64)).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_N);
    let mut l = vec![Complex::new(0.0f32, 0.0); FFT_N];
    let mut r = l.clone();
    let mut scratch = vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()];
    let mut out = BandFrames { bands: Vec::with_capacity(frames), total: Vec::with_capacity(frames) };
    for f in 0..frames {
        let s0 = f * HOP;
        for i in 0..FFT_N {
            let x = a.frames.get(s0 + i).copied().unwrap_or([0.0; 2]);
            l[i] = Complex::new(x[0] * win[i], 0.0);
            r[i] = Complex::new(x[1] * win[i], 0.0);
        }
        fft.process_with_scratch(&mut l, &mut scratch);
        fft.process_with_scratch(&mut r, &mut scratch);
        let mut bands = [0f64; NB];
        let mut total = 0f64;
        for k in 1..FFT_N / 2 {
            let p = (l[k].norm_sqr() + r[k].norm_sqr()) as f64;
            total += p;
            if let Some(b) = bins[k] {
                bands[b] += p;
            }
        }
        out.bands.push(bands.map(|p| p * scale));
        out.total.push(total * scale);
    }
    out
}

fn to_db(ms: f64) -> Option<f64> {
    (ms > 1e-12).then(|| round(10.0 * ms.log10(), 2))
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackMeasure {
    pub track: usize,
    pub lufs: Option<f64>,
    pub short_term_max: Option<f64>,
    /// Sample peak, dBFS (−120 for silence).
    pub peak_db: f64,
    /// Track LUFS − mix LUFS.
    pub relative_lu: Option<f64>,
    /// Level of each band over the whole mix, dB RMS; `None` when silent there.
    pub bands_db: Vec<Option<f64>>,
    /// Each band's share of the track's energy, %.
    pub bands_pct: Vec<f64>,
}

/// Two tracks in one band, over the frames where both are active there (`ACTIVE_DB`).
/// `gap_db` = |a_db − b_db|: the smaller, the closer their levels; `flagged` when it is at most
/// `OVERLAP_GAP_DB` and the band matters to both (`OVERLAP_SHARE_MIN_PCT`, `OVERLAP_MIN_TIME_PCT`).
#[derive(Debug, Clone, Serialize)]
pub struct Overlap {
    pub band: usize,
    pub a: usize,
    pub b: usize,
    pub a_db: f64,
    pub b_db: f64,
    pub a_pct: f64,
    pub b_pct: f64,
    pub gap_db: f64,
    /// Share of the mix's frames where both are active in the band, %.
    pub time_pct: f64,
    pub flagged: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SumMeasure {
    pub lufs: Option<f64>,
    pub short_term_max: Option<f64>,
    pub peak_db: f64,
    pub bands_db: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportMeasure {
    /// True when the mix has a master (the numbers are after it).
    pub mastered: bool,
    pub target_lufs: Option<f64>,
    pub ceiling_db: Option<f64>,
    pub stats: Option<MasterStats>,
    /// E2's measurements and automatic check of what the export would be.
    pub measure: Measure,
}

/// What a suggestion is about, to find it again in a new measurement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// `Overlap::gap_db` of tracks `a` < `b` in `band`.
    Gap { band: usize, a: usize, b: usize },
    /// `TrackMeasure::relative_lu`.
    Relative { track: usize },
    /// True peak of the export.
    ExportTruePeak,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GainChange {
    pub track: usize,
    pub from_db: f64,
    pub to_db: f64,
}

/// The mix edit a suggestion makes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Edit {
    /// Replace the track's EQ with `eq`.
    Eq { track: usize, eq: EqSettings },
    /// Set track volumes.
    Gain { changes: Vec<GainChange> },
}

/// The EQ stage a `band_overlap` suggestion changes, and to what.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cut {
    pub track: usize,
    /// "low_cut", "bell", "low_shelf" or "high_shelf".
    pub stage: &'static str,
    pub hz: f64,
    /// Gain change of the stage (dB, negative); 0 for a low cut.
    pub db: f64,
    /// The E4 preset the new EQ equals, if any.
    pub preset: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    /// "band_overlap", "track_quiet", "track_loud" or "sum_peak".
    pub code: &'static str,
    pub target: Target,
    /// The measured value of the target and the threshold it crossed.
    pub value: f64,
    pub threshold: f64,
    /// Which way the value moves once applied.
    pub expect: Expect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlap: Option<Overlap>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<Cut>,
    pub edit: Edit,
}

/// The thresholds above, for the screen's definitions.
#[derive(Debug, Clone, Serialize)]
pub struct Rules {
    pub active_db: f64,
    pub overlap_min_time_pct: f64,
    pub overlap_share_min_pct: f64,
    pub overlap_gap_db: f64,
    pub quiet_lu: f64,
    pub loud_lu: f64,
    pub sum_tp_max_db: f64,
}

pub const RULES: Rules = Rules {
    active_db: ACTIVE_DB,
    overlap_min_time_pct: OVERLAP_MIN_TIME_PCT,
    overlap_share_min_pct: OVERLAP_SHARE_MIN_PCT,
    overlap_gap_db: OVERLAP_GAP_DB,
    quiet_lu: QUIET_LU,
    loud_lu: LOUD_LU,
    sum_tp_max_db: SUM_TP_MAX_DB,
};

#[derive(Debug, Clone, Serialize)]
pub struct MixMeasure {
    pub rules: Rules,
    pub bands: Vec<Band>,
    /// The audible tracks, in mix order.
    pub tracks: Vec<TrackMeasure>,
    /// Every pair and band where both tracks are active together.
    pub overlaps: Vec<Overlap>,
    pub sum: SumMeasure,
    pub export: ExportMeasure,
    pub suggestions: Vec<Suggestion>,
    /// `metric` of the target asked for with the measurement (the screen follows an applied suggestion).
    pub followed: Option<f64>,
}

fn overlap(band: usize, (a, fa): (usize, &BandFrames), (b, fb): (usize, &BandFrames)) -> Option<Overlap> {
    let gate = 10f64.powf(ACTIVE_DB / 10.0);
    let (mut n, mut sa, mut sb, mut ta, mut tb) = (0usize, 0f64, 0f64, 0f64, 0f64);
    for f in 0..fa.bands.len().min(fb.bands.len()) {
        let (x, y) = (fa.bands[f][band], fb.bands[f][band]);
        if x >= gate && y >= gate {
            n += 1;
            sa += x;
            sb += y;
            ta += fa.total[f];
            tb += fb.total[f];
        }
    }
    if n == 0 {
        return None;
    }
    let a_db = 10.0 * (sa / n as f64).log10();
    let b_db = 10.0 * (sb / n as f64).log10();
    let a_pct = 100.0 * sa / ta.max(1e-30);
    let b_pct = 100.0 * sb / tb.max(1e-30);
    let time_pct = 100.0 * n as f64 / fa.bands.len().max(1) as f64;
    let gap_db = (a_db - b_db).abs();
    let flagged = time_pct >= OVERLAP_MIN_TIME_PCT && a_pct >= OVERLAP_SHARE_MIN_PCT && b_pct >= OVERLAP_SHARE_MIN_PCT && gap_db <= OVERLAP_GAP_DB;
    Some(Overlap {
        band,
        a,
        b,
        a_db: round(a_db, 2),
        b_db: round(b_db, 2),
        a_pct: round(a_pct, 1),
        b_pct: round(b_pct, 1),
        gap_db: round(gap_db, 2),
        time_pct: round(time_pct, 1),
        flagged,
    })
}

fn band_summary(bf: &BandFrames) -> (Vec<Option<f64>>, Vec<f64>) {
    let frames = bf.bands.len().max(1) as f64;
    let total: f64 = bf.total.iter().sum();
    let sums: Vec<f64> = (0..NB).map(|b| bf.bands.iter().map(|f| f[b]).sum()).collect();
    (sums.iter().map(|s| to_db(s / frames)).collect(), sums.iter().map(|s| if total > 0.0 { round(100.0 * s / total, 1) } else { 0.0 }).collect())
}

/// Measure the mix (see the module notes) and suggest edits. `follow` asks for one target's value.
pub fn measure(m: &Mix, srcs: &Sources, cfg: &Value, follow: Option<&Target>) -> Result<MixMeasure, String> {
    mix::validate(m)?;
    let sr = mix::sample_rate(m, srcs)?;
    let n = mix::mix_len(m, srcs, sr);
    if n as f64 / sr as f64 > mix::MAX_SECONDS {
        return Err(format!("the mix is longer than {} minutes", mix::MAX_SECONDS / 60.0));
    }
    let mut sum = vec![[0.0f32; 2]; n];
    let mut tracks = vec![];
    let mut frames = vec![];
    // one track at a time (a long track is ~90 MB); its two analyses run side by side
    for (ti, (t, on)) in m.tracks.iter().zip(mix::audible(m)).enumerate() {
        if !on {
            continue;
        }
        let mut buf = vec![[0.0f32; 2]; n];
        mix::add_track(&mut buf, ti, t, srcs, sr)?;
        for (s, b) in sum.iter_mut().zip(&buf) {
            s[0] += b[0];
            s[1] += b[1];
        }
        let a = Audio { sr, frames: buf };
        let (loud, bf) = std::thread::scope(|s| {
            let bf = s.spawn(|| band_frames(&a));
            (analyze::integrated_and_short_term_max(&a), bf.join().expect("band thread"))
        });
        let (lufs, short_term_max) = loud?;
        let (bands_db, bands_pct) = band_summary(&bf);
        tracks.push(TrackMeasure { track: ti, lufs, short_term_max, peak_db: round(edit::sample_peak_db(&a), 2), relative_lu: None, bands_db, bands_pct });
        frames.push(bf);
    }
    let sum = Audio { sr, frames: sum };
    let (loud, bf) = std::thread::scope(|s| {
        let bf = s.spawn(|| band_frames(&sum));
        (analyze::integrated_and_short_term_max(&sum), bf.join().expect("band thread"))
    });
    let (lufs, short_term_max) = loud?;
    let sum_m = SumMeasure { lufs, short_term_max, peak_db: round(edit::sample_peak_db(&sum), 2), bands_db: band_summary(&bf).0 };
    for t in &mut tracks {
        t.relative_lu = t.lufs.zip(lufs).map(|(a, b)| round(a - b, 2));
    }
    let mut overlaps = vec![];
    for band in 0..NB {
        for i in 0..tracks.len() {
            for j in i + 1..tracks.len() {
                overlaps.extend(overlap(band, (tracks[i].track, &frames[i]), (tracks[j].track, &frames[j])));
            }
        }
    }
    let out = mix::master_sum(m, sum, cfg)?;
    let export = ExportMeasure { mastered: m.master.is_some() && out.target_lufs.is_some(), target_lufs: out.target_lufs, ceiling_db: out.ceiling_db, stats: out.stats, measure: master::measure(&out.audio, false)? };
    let mut me = MixMeasure { rules: RULES, bands: BANDS.to_vec(), tracks, overlaps, sum: sum_m, export, suggestions: vec![], followed: None };
    me.suggestions = suggest(m, &me, &eq::presets(cfg));
    me.followed = follow.and_then(|t| metric(&me, t));
    Ok(me)
}

/// The value `target` refers to in `me`.
pub fn metric(me: &MixMeasure, target: &Target) -> Option<f64> {
    match *target {
        Target::Gap { band, a, b } => me.overlaps.iter().find(|o| o.band == band && o.a == a && o.b == b).map(|o| o.gap_db),
        Target::Relative { track } => me.tracks.iter().find(|t| t.track == track).and_then(|t| t.relative_lu),
        Target::ExportTruePeak => me.export.measure.true_peak_db,
    }
}

/// `eq` with its `preset` set to the E4 preset it equals (whatever that one's name), else none.
fn name_preset(mut eq: EqSettings, presets: &[(String, String, EqSettings)]) -> EqSettings {
    eq.preset = None;
    eq.preset = presets.iter().find(|(_, _, p)| EqSettings { preset: None, ..p.clone() } == eq).map(|(id, _, _)| id.clone());
    eq
}

/// A cut of `band` by `cut_db` on top of the track's EQ `cur`: the new settings and what changed.
pub fn cut_eq(cur: Option<&EqSettings>, band: usize, cut_db: f64) -> Option<(EqSettings, &'static str, f64, f64)> {
    let base = cur.cloned().unwrap_or_default();
    let mut eq = base.clone();
    let b = BANDS[band];
    if b.id == "sub" {
        let hz = SUB_CUT_HZ.into_iter().find(|h| base.low_cut_hz < *h)?;
        eq.low_cut_hz = hz;
        return Some((eq, "low_cut", hz, 0.0));
    }
    let fc = (b.lo * b.hi).sqrt().clamp(eq::MID_HZ.0, eq::MID_HZ.1);
    let bell_free = base.mid_db == 0.0 || (base.mid_hz / fc).log2().abs() <= 0.5;
    if bell_free {
        if base.mid_db == 0.0 {
            eq.mid_hz = fc;
        }
        eq.mid_db = round((base.mid_db - cut_db).max(eq::GAIN_DB.0), 1);
        let db = round(eq.mid_db - base.mid_db, 1);
        return (db < 0.0).then_some((eq.clone(), "bell", eq.mid_hz, db));
    }
    if b.hi <= 500.0 && base.low_db == 0.0 {
        eq.low_hz = b.hi;
        eq.low_db = -cut_db;
        return Some((eq, "low_shelf", b.hi, -cut_db));
    }
    if b.lo >= 2000.0 && base.high_db == 0.0 {
        eq.high_hz = b.lo.clamp(eq::HIGH_HZ.0, eq::HIGH_HZ.1);
        eq.high_db = -cut_db;
        return Some((eq.clone(), "high_shelf", eq.high_hz, -cut_db));
    }
    None
}

fn gain_to(m: &Mix, track: usize, delta: f64) -> GainChange {
    let from = m.tracks[track].gain_db;
    GainChange { track, from_db: from, to_db: round((from + delta).clamp(mix::TRACK_GAIN_DB.0, mix::TRACK_GAIN_DB.1), 1) }
}

/// The gain (dB) that moves a track from `rel` to `target` LU under the mix, the other tracks
/// unchanged and loudness adding as power (uncorrelated tracks): the track's share of the mix's
/// power goes from q = 10^(rel/10) to r = 10^(target/10), so its gain is r/(1−r) · (1−q)/q.
pub fn gain_for(rel: f64, target: f64) -> f64 {
    let (q, r) = (10f64.powf(rel / 10.0), 10f64.powf(target / 10.0));
    if q >= 0.999 || r >= 0.999 {
        return target - rel;
    }
    10.0 * (r / (1.0 - r) * (1.0 - q) / q).log10()
}

/// Suggestions from a measurement of `m` (see the module notes for the rules).
pub fn suggest(m: &Mix, me: &MixMeasure, presets: &[(String, String, EqSettings)]) -> Vec<Suggestion> {
    let mut out = vec![];
    // the export clips: lower every audible track by the excess
    if !me.export.mastered
        && let Some(tp) = me.export.measure.true_peak_db.filter(|tp| *tp > SUM_TP_MAX_DB)
    {
        let delta = ((SUM_TP_MAX_DB - tp) * 10.0).floor() / 10.0;
        let changes: Vec<GainChange> = me.tracks.iter().map(|t| gain_to(m, t.track, delta)).filter(|c| c.to_db < c.from_db).collect();
        if !changes.is_empty() {
            out.push(Suggestion { code: "sum_peak", target: Target::ExportTruePeak, value: tp, threshold: SUM_TP_MAX_DB, expect: Expect::Down, overlap: None, cut: None, edit: Edit::Gain { changes } });
        }
    }
    // track loudness relative to the mix
    let voiced = me.tracks.iter().filter(|t| t.lufs.is_some()).count();
    if voiced >= 2 {
        for t in &me.tracks {
            let Some(rel) = t.relative_lu else { continue };
            let (code, threshold, target, expect) = if rel < QUIET_LU {
                ("track_quiet", QUIET_LU, QUIET_TARGET_LU, Expect::Up)
            } else if rel > LOUD_LU {
                ("track_loud", LOUD_LU, LOUD_TARGET_LU, Expect::Down)
            } else {
                continue;
            };
            let c = gain_to(m, t.track, gain_for(rel, target));
            if (c.to_db - c.from_db).abs() < 0.1 {
                continue;
            }
            out.push(Suggestion { code, target: Target::Relative { track: t.track }, value: rel, threshold, expect, overlap: None, cut: None, edit: Edit::Gain { changes: vec![c] } });
        }
    }
    // band overlaps: the closest pairs first, one per band
    let mut flagged: Vec<&Overlap> = me.overlaps.iter().filter(|o| o.flagged).collect();
    flagged.sort_by(|x, y| x.gap_db.total_cmp(&y.gap_db).then(x.band.cmp(&y.band)));
    let mut bands_done = [false; NB];
    let mut n = 0;
    for o in flagged {
        if n >= MAX_OVERLAP_HINTS || bands_done[o.band] {
            continue;
        }
        // the quieter of the two in this band (equal: the one the band matters less to)
        let quieter = if (o.a_db, o.a_pct) < (o.b_db, o.b_pct) { o.a } else { o.b };
        let cut_db = round((OVERLAP_GAP_DB - o.gap_db).clamp(CUT_DB.0, CUT_DB.1) * 2.0, 0) / 2.0;
        let Some((eq, stage, hz, db)) = cut_eq(m.tracks[quieter].eq.as_ref().filter(|e| e.is_active()), o.band, cut_db) else { continue };
        let eq = name_preset(eq, presets);
        let cut = Cut { track: quieter, stage, hz, db, preset: eq.preset.clone() };
        bands_done[o.band] = true;
        n += 1;
        out.push(Suggestion {
            code: "band_overlap",
            target: Target::Gap { band: o.band, a: o.a, b: o.b },
            value: o.gap_db,
            threshold: OVERLAP_GAP_DB,
            expect: Expect::Up,
            overlap: Some(o.clone()),
            cut: Some(cut),
            edit: Edit::Eq { track: quieter, eq },
        });
    }
    out
}

/// `m` with `edit` made (the mixer does the same in the frontend, as an undoable change).
pub fn apply(m: &Mix, edit: &Edit) -> Result<Mix, String> {
    let mut m = m.clone();
    let bad = |t: usize| format!("track {} does not exist", t + 1);
    match edit {
        Edit::Eq { track, eq } => m.tracks.get_mut(*track).ok_or_else(|| bad(*track))?.eq = Some(eq.clone()),
        Edit::Gain { changes } => {
            for c in changes {
                m.tracks.get_mut(c.track).ok_or_else(|| bad(c.track))?.gain_db = c.to_db;
            }
        }
    }
    mix::validate(&m)?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::mix::{Clip, MixMaster, Track};
    use serde_json::json;
    use std::f64::consts::TAU;
    use std::sync::Arc;

    const SR: u32 = 48_000;
    const SECS: f64 = 6.0;

    /// Sum of sines (Hz, amplitude), the same on both channels.
    fn tones(parts: &[(f64, f64)]) -> Arc<Audio> {
        let n = (SECS * SR as f64) as usize;
        Arc::new(Audio {
            sr: SR,
            frames: (0..n)
                .map(|i| {
                    let t = i as f64 / SR as f64;
                    let x = parts.iter().map(|(f, a)| a * (TAU * f * t).sin()).sum::<f64>() as f32;
                    [x, x]
                })
                .collect(),
        })
    }

    fn track(name: &str, take: &str, gain_db: f64) -> Track {
        Track {
            name: name.into(),
            gain_db,
            clips: vec![Clip { take: take.into(), variant: 1, start: 0.0, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 }],
            ..Default::default()
        }
    }

    fn mix_of(tracks: Vec<Track>) -> Mix {
        Mix { id: "m".into(), name: "m".into(), tracks, master: None, tempo: None, loop_range: None, pending: vec![], key: None, chords: vec![] }
    }

    fn srcs(items: &[(&str, Arc<Audio>)]) -> Sources {
        items.iter().map(|(k, a)| ((k.to_string(), 1), a.clone())).collect()
    }

    fn cfg() -> Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/defaults/config.json");
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    fn band(id: &str) -> usize {
        BANDS.iter().position(|b| b.id == id).unwrap()
    }

    /// Apply `s`, measure again and check its value moved the way it says (the H4 acceptance).
    fn applied_moves(m: &Mix, s: &Sources, sug: &Suggestion) -> (f64, f64) {
        let after = apply(m, &sug.edit).unwrap();
        let me = measure(&after, s, &cfg(), Some(&sug.target)).unwrap();
        let v = me.followed.expect("the target is still measured");
        eprintln!("{} {:?}: {} -> {v}", sug.code, sug.target, sug.value);
        match sug.expect {
            Expect::Up => assert!(v > sug.value + 0.5, "{} should go up: {} -> {v}", sug.code, sug.value),
            Expect::Down => assert!(v < sug.value - 0.5, "{} should go down: {} -> {v}", sug.code, sug.value),
        }
        (sug.value, v)
    }

    #[test]
    fn a_sine_reads_its_level_in_its_band() {
        let a = tones(&[(1000.0, 1.0)]);
        let bf = band_frames(&a);
        let (db, pct) = band_summary(&bf);
        // full-scale sine: mean square 0.5 = -3 dB (the last frame is half empty)
        assert!((db[band("mid")].unwrap() + 3.0).abs() < 0.3, "{db:?}");
        assert!(pct[band("mid")] > 99.0, "{pct:?}");
        assert!(db[band("bass")].is_none_or(|d| d < -60.0), "{db:?}");
        let a = tones(&[(90.0, 0.5), (3000.0, 0.5)]);
        let (db, pct) = band_summary(&band_frames(&a));
        assert!((db[band("bass")].unwrap() + 9.0).abs() < 0.3, "{db:?}");
        assert!((pct[band("bass")] - 50.0).abs() < 1.0 && (pct[band("presence")] - 50.0).abs() < 1.0, "{pct:?}");
    }

    #[test]
    fn measures_tracks_relative_to_the_mix() {
        let s = srcs(&[("a", tones(&[(440.0, 0.3)])), ("b", tones(&[(660.0, 0.3)]))]);
        let m = mix_of(vec![track("a", "a", 0.0), track("b", "b", -6.0)]);
        let me = measure(&m, &s, &json!({}), None).unwrap();
        assert_eq!(me.tracks.len(), 2);
        let (a, b) = (&me.tracks[0], &me.tracks[1]);
        assert!((a.lufs.unwrap() - b.lufs.unwrap() - 6.0).abs() < 0.2, "{a:?} {b:?}");
        // two uncorrelated tracks 6 dB apart: the louder is 10*log10(1/1.25) = -0.97 LU under the sum
        assert!((a.relative_lu.unwrap() + 0.97).abs() < 0.2, "{a:?}");
        assert!(a.short_term_max.is_some() && (a.peak_db - 20.0 * 0.3f64.log10()).abs() < 0.1);
        assert!(!me.export.mastered && me.export.measure.true_peak_db.is_some());
        // a muted track is not measured
        let mut m2 = m.clone();
        m2.tracks[1].mute = true;
        let me = measure(&m2, &s, &json!({}), None).unwrap();
        assert_eq!(me.tracks.iter().map(|t| t.track).collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn overlap_needs_close_levels_shared_energy_and_shared_time() {
        // drums: 80 Hz + 3 kHz; bass: 100 Hz, 2 dB under the drums at 60-120 Hz
        let drums = tones(&[(80.0, 0.4), (3000.0, 0.2)]);
        let bass = tones(&[(100.0, 0.4 * 10f64.powf(-2.0 / 20.0))]);
        let s = srcs(&[("d", drums), ("b", bass)]);
        let m = mix_of(vec![track("鼓", "d", 0.0), track("貝斯", "b", 0.0)]);
        let me = measure(&m, &s, &json!({}), None).unwrap();
        let o = me.overlaps.iter().find(|o| o.band == band("bass")).unwrap();
        assert!(o.flagged && (o.gap_db - 2.0).abs() < 0.3 && o.time_pct > 90.0, "{o:?}");
        assert!(!me.overlaps.iter().any(|o| o.flagged && o.band != band("bass")));
        // 10 dB apart: no overlap
        let mut m2 = m.clone();
        m2.tracks[1].gain_db = -8.0;
        let me = measure(&m2, &s, &json!({}), None).unwrap();
        assert!(!me.overlaps.iter().any(|o| o.flagged), "{:?}", me.overlaps);
        // the bass only in the first second: not enough time together
        let mut m3 = m.clone();
        m3.tracks[1].clips[0].length = Some(1.0);
        let me = measure(&m3, &s, &json!({}), None).unwrap();
        assert!(!me.overlaps.iter().any(|o| o.flagged), "{:?}", me.overlaps);
    }

    #[test]
    fn band_overlap_cut_widens_the_gap() {
        let drums = tones(&[(80.0, 0.4), (3000.0, 0.2)]);
        let bass = tones(&[(100.0, 0.35)]);
        let s = srcs(&[("d", drums), ("b", bass)]);
        let m = mix_of(vec![track("鼓", "d", 0.0), track("貝斯", "b", 0.0)]);
        let me = measure(&m, &s, &cfg(), None).unwrap();
        let sug = me.suggestions.iter().find(|x| x.code == "band_overlap").expect("an overlap suggestion");
        assert_eq!(sug.target, Target::Gap { band: band("bass"), a: 0, b: 1 });
        let cut = sug.cut.as_ref().unwrap();
        // the bass is the quieter one at 60-120 Hz: its bell at the band centre (clamped to 100 Hz)
        assert_eq!((cut.track, cut.stage, cut.hz), (1, "bell", 100.0));
        assert!(cut.db <= -CUT_DB.0 && cut.db >= -CUT_DB.1, "{cut:?}");
        assert!(sug.value < OVERLAP_GAP_DB && sug.threshold == OVERLAP_GAP_DB);
        applied_moves(&m, &s, sug);
    }

    #[test]
    fn sub_overlap_gets_the_low_cut_preset() {
        let kick = tones(&[(45.0, 0.4), (2500.0, 0.1)]);
        let bass = tones(&[(50.0, 0.33), (150.0, 0.2)]);
        let s = srcs(&[("k", kick), ("b", bass)]);
        let m = mix_of(vec![track("鼓", "k", 0.0), track("貝斯", "b", 0.0)]);
        let me = measure(&m, &s, &cfg(), None).unwrap();
        let sug = me.suggestions.iter().find(|x| x.code == "band_overlap").expect("an overlap suggestion");
        assert_eq!(sug.target, Target::Gap { band: band("sub"), a: 0, b: 1 });
        let cut = sug.cut.as_ref().unwrap();
        assert_eq!((cut.track, cut.stage, cut.hz, cut.preset.as_deref()), (1, "low_cut", 40.0, Some("low_cut")));
        applied_moves(&m, &s, sug);
        // a second time steps up to 60 Hz, then there is nothing left to offer
        let mut eq = EqSettings { low_cut_hz: 40.0, ..Default::default() };
        assert_eq!(cut_eq(Some(&eq), band("sub"), 3.0).unwrap().0.low_cut_hz, 60.0);
        eq.low_cut_hz = 60.0;
        assert!(cut_eq(Some(&eq), band("sub"), 3.0).is_none());
    }

    #[test]
    fn cuts_use_a_free_stage_and_stop_at_the_limit() {
        // bell busy at 3 kHz: a 60-120 Hz cut goes to the low shelf, a 5 kHz+ one to the high shelf
        let busy = EqSettings { mid_db: 2.0, mid_hz: 3000.0, ..Default::default() };
        let (eq, stage, hz, db) = cut_eq(Some(&busy), band("bass"), 4.0).unwrap();
        assert_eq!((stage, hz, db, eq.low_db, eq.mid_db), ("low_shelf", 120.0, -4.0, -4.0, 2.0));
        let (_, stage, hz, _) = cut_eq(Some(&busy), band("air"), 4.0).unwrap();
        assert_eq!((stage, hz), ("high_shelf", 5000.0));
        // bell near the band: deepen it, down to -12 dB and no further
        let near = EqSettings { mid_db: -10.0, mid_hz: 1100.0, ..Default::default() };
        let (eq, stage, _, db) = cut_eq(Some(&near), band("mid"), 4.0).unwrap();
        assert_eq!((stage, eq.mid_hz, eq.mid_db, db), ("bell", 1100.0, -12.0, -2.0));
        assert!(cut_eq(Some(&eq), band("mid"), 4.0).is_none());
        // a busy mid band with every stage in use: nothing
        let full = EqSettings { mid_db: 2.0, mid_hz: 200.0, low_db: 1.0, high_db: 1.0, ..Default::default() };
        assert!(cut_eq(Some(&full), band("presence"), 4.0).is_none());
    }

    #[test]
    fn quiet_track_gets_raised() {
        let s = srcs(&[("a", tones(&[(440.0, 0.3)])), ("b", tones(&[(2000.0, 0.3)]))]);
        let m = mix_of(vec![track("a", "a", 0.0), track("b", "b", -26.0)]);
        let me = measure(&m, &s, &cfg(), None).unwrap();
        let sug = me.suggestions.iter().find(|x| x.code == "track_quiet").expect("quiet");
        assert_eq!(sug.target, Target::Relative { track: 1 });
        assert!(sug.value < QUIET_LU);
        let Edit::Gain { changes } = &sug.edit else { panic!() };
        assert_eq!(changes[0].from_db, -26.0);
        assert!(changes[0].to_db > -26.0);
        let (_, after) = applied_moves(&m, &s, sug);
        assert!((after - QUIET_TARGET_LU).abs() < 0.5, "{after}");
    }

    #[test]
    fn dominant_track_gets_lowered() {
        let s = srcs(&[("a", tones(&[(440.0, 0.3)])), ("b", tones(&[(2000.0, 0.3)])), ("c", tones(&[(150.0, 0.3)]))]);
        let m = mix_of(vec![track("a", "a", 6.0), track("b", "b", -10.0), track("c", "c", -10.0)]);
        let me = measure(&m, &s, &cfg(), None).unwrap();
        let sug = me.suggestions.iter().find(|x| x.code == "track_loud").expect("loud");
        assert_eq!(sug.target, Target::Relative { track: 0 });
        assert!(sug.value > LOUD_LU);
        let (_, after) = applied_moves(&m, &s, sug);
        assert!((after - LOUD_TARGET_LU).abs() < 0.5, "{after}");
    }

    #[test]
    fn hot_sum_gets_every_track_lowered_unless_mastered() {
        let s = srcs(&[("a", tones(&[(440.0, 0.7)])), ("b", tones(&[(660.0, 0.7)]))]);
        let m = mix_of(vec![track("a", "a", 0.0), track("b", "b", 0.0)]);
        let me = measure(&m, &s, &cfg(), None).unwrap();
        let sug = me.suggestions.iter().find(|x| x.code == "sum_peak").expect("sum peak");
        assert!(sug.value > SUM_TP_MAX_DB);
        let Edit::Gain { changes } = &sug.edit else { panic!() };
        assert_eq!(changes.len(), 2);
        let (_, after) = applied_moves(&m, &s, sug);
        assert!(after <= SUM_TP_MAX_DB + 0.1, "{after}");
        // with a master the limiter holds the ceiling: no suggestion, and the export is measured after it
        let mut mm = m.clone();
        mm.master = Some(MixMaster { loudness: Some(json!("video")), style: None });
        let me = measure(&mm, &s, &cfg(), None).unwrap();
        assert!(me.export.mastered && me.export.target_lufs == Some(-14.0));
        assert!(me.export.measure.true_peak_db.unwrap() <= me.export.ceiling_db.unwrap() + 0.1);
        assert!(!me.suggestions.iter().any(|x| x.code == "sum_peak"));
    }

    #[test]
    fn suggestions_serialize_with_their_measurements() {
        let s = srcs(&[("d", tones(&[(80.0, 0.4)])), ("b", tones(&[(100.0, 0.35)]))]);
        let m = mix_of(vec![track("鼓", "d", 0.0), track("貝斯", "b", 0.0)]);
        let me = measure(&m, &s, &cfg(), None).unwrap();
        let v = serde_json::to_value(&me).unwrap();
        let sug = &v["suggestions"][0];
        assert_eq!(sug["code"], "band_overlap");
        assert!(sug["value"].is_number() && sug["threshold"].is_number());
        assert_eq!(sug["target"]["kind"], "gap");
        assert_eq!(sug["edit"]["kind"], "eq");
        assert!(sug["overlap"]["a_db"].is_number() && sug["overlap"]["b_pct"].is_number());
        // the target the screen sends back round-trips
        let t: Target = serde_json::from_value(sug["target"].clone()).unwrap();
        assert_eq!(metric(&me, &t), Some(me.suggestions[0].value));
        // applying an edit to a missing track is refused
        assert!(apply(&m, &Edit::Gain { changes: vec![GainChange { track: 5, from_db: 0.0, to_db: 1.0 }] }).is_err());
    }
}
