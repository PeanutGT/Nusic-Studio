//! Simple multitrack mixing (milestone E3).
//!
//! A mix is 1–8 tracks of clips. A clip plays part of one take variant (with that variant's saved
//! E1 edits) at a place on the timeline, with its own gain and fades. Clips that overlap on the
//! same track crossfade over the overlap. Each track has a gain, a balance (pan), mute, solo and
//! an optional EQ (milestone E4).
//! An optional master (E2's loudness preset and style) runs over the sum.
//!
//! Preview and export both come from `render_mix`, so what you hear is what gets written.
//! Track stems are rendered one at a time by `render_track` (same code, same gain and pan, no
//! master) so eight long tracks never sit in memory at once.

use super::edit::{self, EditOp};
use super::json::{read_json, write_json};
use super::pipeline::slugify;
use super::post::analyze;
use super::post::audio::{self, Audio, Tags};
use super::post::automation::{self, Point};
use super::post::effects::{self, Effects};
use super::post::eq::{self, EqSettings};
use super::post::metronome;
use super::midi::{self, MidiPart};
use super::plugins;
use crate::plugin_host::proto::Slot;
use super::post::ops::{self, MasterStats};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const MAX_TRACKS: usize = 8;
pub const MAX_CLIPS_PER_TRACK: usize = 64;
pub const TRACK_GAIN_DB: (f64, f64) = (-60.0, 12.0);
/// Longest mix rendered (seconds): keeps a slip of the mouse from allocating gigabytes.
pub const MAX_SECONDS: f64 = 20.0 * 60.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    /// Take id (its folder name in the library).
    pub take: String,
    pub variant: i64,
    /// Where the clip starts on the timeline, seconds.
    pub start: f64,
    /// Where in the (edited) variant the clip starts playing, seconds.
    #[serde(default)]
    pub offset: f64,
    /// How much of the variant it plays; none = to the end.
    #[serde(default)]
    pub length: Option<f64>,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub gain_db: f64,
    /// Balance, -1 (left) .. 1 (right).
    #[serde(default)]
    pub pan: f64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// Tone of the whole track, before its gain and balance (E4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<EqSettings>,
    /// Built-in effects after the EQ (E6c).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<Effects>,
    /// A MIDI track (E6d) plays these notes through a SoundFont instead of clips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi: Option<MidiPart>,
    /// Third-party plugins (E6f) after the EQ, before the automation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<Slot>,
    /// Volume automation on the mix timeline, after the EQ and before gain and balance (E5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<Point>,
    #[serde(default)]
    pub clips: Vec<Clip>,
}

/// E2's master over the mix: a loudness preset id (or LUFS number) and a style.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixMaster {
    pub loudness: Option<Value>,
    #[serde(default)]
    pub style: Option<String>,
}

/// Tempo and meter of a mix (E6b): drives the bar/beat ruler, snapping and the metronome.
/// `offset` is where a bar starts (seconds); bars repeat from there both ways.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tempo {
    pub bpm: f64,
    #[serde(default = "four")]
    pub beats_per_bar: u32,
    #[serde(default)]
    pub offset: f64,
}

fn four() -> u32 {
    4
}

pub const BPM_RANGE: (f64, f64) = (20.0, 300.0);
pub const BEATS_PER_BAR_MAX: u32 = 16;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mix {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub master: Option<MixMaster>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<Tempo>,
    /// Loop region of the player, seconds on the timeline (E6b). Playback only.
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub loop_range: Option<[f64; 2]>,
    /// AI performances of MIDI tracks (G1) still in the queue; each becomes a track when done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<super::perform::Pending>,
    /// Key of the song, as key detection spells it ("A minor"): drives the preset progressions
    /// and the piano roll's in-key notes (H2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Chord track (H2): chord names at beats of the tempo grid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chords: Vec<super::chords::ChordMark>,
}

fn finite_in(x: f64, lo: f64, hi: f64) -> bool {
    x.is_finite() && x >= lo && x <= hi
}

pub fn validate(m: &Mix) -> Result<(), String> {
    if m.tracks.len() > MAX_TRACKS {
        return Err(format!("too many tracks ({}, at most {MAX_TRACKS})", m.tracks.len()));
    }
    if let Some(t) = &m.tempo {
        if !finite_in(t.bpm, BPM_RANGE.0, BPM_RANGE.1) {
            return Err(format!("tempo {} BPM is outside {}..{} BPM", t.bpm, BPM_RANGE.0, BPM_RANGE.1));
        }
        if t.beats_per_bar == 0 || t.beats_per_bar > BEATS_PER_BAR_MAX {
            return Err(format!("{} beats per bar is outside 1..{BEATS_PER_BAR_MAX}", t.beats_per_bar));
        }
        if !finite_in(t.offset, 0.0, MAX_SECONDS) {
            return Err(format!("bad tempo offset {}", t.offset));
        }
    }
    super::chords::validate(&m.chords, m.key.as_deref())?;
    if let Some([a, b]) = m.loop_range {
        if !(finite_in(a, 0.0, MAX_SECONDS) && finite_in(b, 0.0, MAX_SECONDS) && b > a) {
            return Err(format!("bad loop region {a}..{b}"));
        }
    }
    for (ti, t) in m.tracks.iter().enumerate() {
        let n = ti + 1;
        if !finite_in(t.gain_db, TRACK_GAIN_DB.0, TRACK_GAIN_DB.1) {
            return Err(format!("track {n}: gain {} dB is outside {}..{} dB", t.gain_db, TRACK_GAIN_DB.0, TRACK_GAIN_DB.1));
        }
        if !finite_in(t.pan, -1.0, 1.0) {
            return Err(format!("track {n}: pan {} is outside -1..1", t.pan));
        }
        if let Some(e) = &t.eq {
            e.validate().map_err(|e| format!("track {n}: {e}"))?;
        }
        if let Some(f) = &t.fx {
            f.validate().map_err(|e| format!("track {n}: {e}"))?;
        }
        if !t.automation.is_empty() {
            automation::validate(&t.automation).map_err(|e| format!("track {n}: {e}"))?;
        }
        plugins::validate(&t.plugins).map_err(|e| format!("track {n}: {e}"))?;
        if let Some(p) = &t.midi {
            p.validate().map_err(|e| format!("track {n}: {e}"))?;
            if !t.clips.is_empty() {
                return Err(format!("track {n}: a MIDI track cannot hold audio clips"));
            }
        }
        if t.clips.len() > MAX_CLIPS_PER_TRACK {
            return Err(format!("track {n}: too many clips ({}, at most {MAX_CLIPS_PER_TRACK})", t.clips.len()));
        }
        for c in &t.clips {
            let bad = |what: &str| Err(format!("track {n}, clip of {}: bad {what}", c.take));
            if c.take.is_empty() || c.take.contains(['/', '\\']) || c.take == "." || c.take == ".." {
                return bad("take id");
            }
            if !finite_in(c.start, 0.0, MAX_SECONDS) {
                return bad("start");
            }
            if !finite_in(c.offset, 0.0, MAX_SECONDS) {
                return bad("offset");
            }
            if c.length.is_some_and(|l| !finite_in(l, 0.01, MAX_SECONDS)) {
                return bad("length");
            }
            if !finite_in(c.gain_db, edit::GAIN_RANGE_DB.0, edit::GAIN_RANGE_DB.1) {
                return bad("gain");
            }
            if !finite_in(c.fade_in, 0.0, MAX_SECONDS) || !finite_in(c.fade_out, 0.0, MAX_SECONDS) {
                return bad("fade");
            }
        }
    }
    Ok(())
}

/// Which tracks the mix plays: the soloed ones when any is soloed, else the unmuted ones.
pub fn audible(m: &Mix) -> Vec<bool> {
    let any_solo = m.tracks.iter().any(|t| t.solo);
    m.tracks.iter().map(|t| if any_solo { t.solo } else { !t.mute }).collect()
}

/// Left and right gain of a balance control: centre is unity on both sides, turning one way
/// lowers the other side linearly to silence (no boost, so panning never pushes a track over 0 dBFS).
pub fn balance(pan: f64) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    ((1.0 - p).min(1.0) as f32, (1.0 + p).min(1.0) as f32)
}

fn db(x: f64) -> f32 {
    10f64.powf(x / 20.0) as f32
}

/// A clip resolved against its source: frame ranges and the fades actually used (with crossfades).
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    /// First source frame played.
    pub from: usize,
    /// Frames played.
    pub len: usize,
    /// First timeline frame.
    pub at: usize,
    pub fade_in: usize,
    pub fade_out: usize,
}

/// Where each clip of a track lands, given its source lengths (`None` = source missing).
/// Clips that overlap an earlier-starting clip crossfade: the later one fades in and the earlier
/// one fades out over the overlap, unless their own fades are already longer.
pub fn place(track: &Track, sr: u32, src_len: &[Option<usize>]) -> Vec<Option<Placed>> {
    let f = |s: f64| (s * sr as f64).round().max(0.0) as usize;
    let mut placed: Vec<Option<Placed>> = track
        .clips
        .iter()
        .zip(src_len)
        .map(|(c, n)| {
            let n = (*n)?;
            let from = f(c.offset).min(n);
            let len = c.length.map_or(n - from, |l| f(l).min(n - from));
            (len > 0).then(|| Placed { from, len, at: f(c.start), fade_in: f(c.fade_in).min(len), fade_out: f(c.fade_out).min(len) })
        })
        .collect();
    let mut order: Vec<usize> = (0..placed.len()).filter(|i| placed[*i].is_some()).collect();
    order.sort_by_key(|i| (placed[*i].as_ref().map(|p| p.at), *i));
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[..k] {
            let (a, b) = (placed[j].clone().unwrap(), placed[i].clone().unwrap());
            let (a_end, b_end) = (a.at + a.len, b.at + b.len);
            if a_end <= b.at {
                continue;
            }
            let ov = a_end.min(b_end) - b.at;
            if let Some(p) = placed[i].as_mut() {
                p.fade_in = p.fade_in.max(ov).min(p.len);
            }
            if let Some(p) = placed[j].as_mut() {
                p.fade_out = p.fade_out.max(a_end - b.at).min(p.len);
            }
        }
    }
    placed
}

/// Gain of frame `k` of a placed clip from its fades: sine in, cosine out (like the edit fades),
/// so a crossfade keeps the power steady.
fn fade_gain(p: &Placed, k: usize) -> f32 {
    let mut g = 1.0f64;
    if k < p.fade_in {
        g *= ((k as f64 / (p.fade_in.max(2) - 1) as f64) * std::f64::consts::FRAC_PI_2).sin();
    }
    let tail = p.len - p.fade_out;
    if k >= tail && p.fade_out > 0 {
        g *= (((k - tail) as f64 / (p.fade_out.max(2) - 1) as f64) * std::f64::consts::FRAC_PI_2).cos();
    }
    g as f32
}

/// The sources a mix needs, already decoded and edited, by (take, variant).
pub type Sources = std::collections::HashMap<(String, i64), Arc<Audio>>;

/// Sample rate of a mix that has only MIDI tracks.
pub const MIDI_ONLY_SR: u32 = 48_000;

/// The tempo MIDI notes are placed with: the mix's, or 120 BPM in 4/4 from 0 s.
pub fn tempo_or_default(m: &Mix) -> Tempo {
    m.tempo.clone().unwrap_or(Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 })
}

/// Where a MIDI track's rendered audio sits in `Sources` (never a take id: those have no `#`).
pub fn midi_key(ti: usize) -> (String, i64) {
    (format!("#midi-{ti}"), 0)
}

fn midi_src<'a>(srcs: &'a Sources, ti: usize, t: &Track) -> Option<&'a Arc<Audio>> {
    t.midi.as_ref().and(srcs.get(&midi_key(ti)))
}

pub fn sample_rate(m: &Mix, srcs: &Sources) -> Result<u32, String> {
    let midi = m.tracks.iter().enumerate().filter_map(|(ti, t)| midi_src(srcs, ti, t)).filter(|a| !a.is_empty()).map(|a| a.sr);
    let mut rates = m.tracks.iter().flat_map(|t| &t.clips).filter_map(|c| srcs.get(&(c.take.clone(), c.variant))).map(|a| a.sr).chain(midi);
    let Some(sr) = rates.next() else { return Err("the mix has no clips to play".into()) };
    if let Some(other) = rates.find(|r| *r != sr) {
        return Err(format!("clips have different sample rates ({sr} Hz and {other} Hz)"));
    }
    Ok(sr)
}

fn src_lens(t: &Track, srcs: &Sources) -> Vec<Option<usize>> {
    t.clips.iter().map(|c| srcs.get(&(c.take.clone(), c.variant)).map(|a| a.len())).collect()
}

/// Length in frames of the whole mix (every track, audible or not, so muting never moves the end).
pub fn mix_len(m: &Mix, srcs: &Sources, sr: u32) -> usize {
    let clips = m.tracks.iter().flat_map(|t| place(t, sr, &src_lens(t, srcs))).flatten().map(|p| p.at + p.len);
    let midi = m.tracks.iter().enumerate().filter_map(|(ti, t)| midi_src(srcs, ti, t)).map(|a| a.len());
    clips.chain(midi).max().unwrap_or(0)
}

/// Add one track (clip gains, fades, crossfades, EQ, plugins, track gain and balance) into `out`.
pub fn add_track(out: &mut [[f32; 2]], ti: usize, t: &Track, srcs: &Sources, sr: u32) -> Result<(), String> {
    let (bl, br) = balance(t.pan);
    let tg = db(t.gain_db);
    let eq = t.eq.as_ref().filter(|e| e.is_active());
    let fx = t.fx.as_ref().filter(|f| f.is_active());
    let plugs = plugins::is_active(&t.plugins);
    if eq.is_none() && fx.is_none() && !plugs && automation::is_flat(&t.automation) {
        add_clips(out, ti, t, srcs, sr, (tg * bl, tg * br));
        return Ok(());
    }
    // EQ, plugins and automation run over the whole track (effects carry over clip edges),
    // then gain and balance.
    let mut track = vec![[0.0f32; 2]; out.len()];
    add_clips(&mut track, ti, t, srcs, sr, (1.0, 1.0));
    if let Some(e) = eq {
        eq::apply_frames(&mut track, sr, e);
    }
    if let Some(f) = fx {
        effects::apply_frames(&mut track, sr, f);
    }
    if plugs {
        let name = if t.name.is_empty() { format!("track {}", ti + 1) } else { t.name.clone() };
        track = plugins::apply(&t.plugins, &Audio { sr, frames: track }).map_err(|e| format!("{name}: {e}"))?.frames;
    }
    automation::apply(&mut track, sr, &t.automation, 0.0);
    let (gl, gr) = (tg * bl, tg * br);
    for (o, s) in out.iter_mut().zip(&track) {
        o[0] += s[0] * gl;
        o[1] += s[1] * gr;
    }
    Ok(())
}

/// Add the clips of one track (clip gains, fades, crossfades), or its rendered MIDI, into `out`,
/// scaled by `(left, right)`.
fn add_clips(out: &mut [[f32; 2]], ti: usize, t: &Track, srcs: &Sources, sr: u32, (left, right): (f32, f32)) {
    if let Some(a) = midi_src(srcs, ti, t) {
        for (o, s) in out.iter_mut().zip(&a.frames) {
            o[0] += s[0] * left;
            o[1] += s[1] * right;
        }
        return;
    }
    for (c, p) in t.clips.iter().zip(place(t, sr, &src_lens(t, srcs))) {
        let (Some(p), Some(src)) = (p, srcs.get(&(c.take.clone(), c.variant))) else { continue };
        let g = db(c.gain_db);
        let (gl, gr) = (g * left, g * right);
        let end = (p.at + p.len).min(out.len());
        for (k, o) in out[p.at.min(end)..end].iter_mut().enumerate() {
            let s = src.frames[p.from + k];
            let fg = fade_gain(&p, k);
            o[0] += s[0] * gl * fg;
            o[1] += s[1] * gr * fg;
        }
    }
}

/// One track alone, as long as the whole mix (so stems line up from 0).
pub fn render_track(m: &Mix, ti: usize, srcs: &Sources) -> Result<Audio, String> {
    let sr = sample_rate(m, srcs)?;
    let mut frames = vec![[0.0f32; 2]; mix_len(m, srcs, sr)];
    add_track(&mut frames, ti, &m.tracks[ti], srcs, sr)?;
    Ok(Audio { sr, frames })
}

/// The sum of the audible tracks, before the master.
pub fn render_sum(m: &Mix, srcs: &Sources) -> Result<Audio, String> {
    validate(m)?;
    let sr = sample_rate(m, srcs)?;
    let n = mix_len(m, srcs, sr);
    if n as f64 / sr as f64 > MAX_SECONDS {
        return Err(format!("the mix is longer than {} minutes", MAX_SECONDS / 60.0));
    }
    let mut frames = vec![[0.0f32; 2]; n];
    for (ti, (t, on)) in m.tracks.iter().zip(audible(m)).enumerate() {
        if on {
            add_track(&mut frames, ti, t, srcs, sr)?;
        }
    }
    Ok(Audio { sr, frames })
}

/// The mix as heard and exported: the sum, then the master when one is set.
pub fn render_mix(m: &Mix, srcs: &Sources, cfg: &Value) -> Result<(Audio, Option<MasterStats>), String> {
    let out = master_sum(m, render_sum(m, srcs)?, cfg)?;
    Ok((out.audio, out.stats))
}

/// The sum after the mix's master: what the loudness step did and aimed for.
pub struct Mastered {
    pub audio: Audio,
    pub stats: Option<MasterStats>,
    /// Target LUFS and true-peak ceiling (dBTP); `None` without a master.
    pub target_lufs: Option<f64>,
    pub ceiling_db: Option<f64>,
}

/// Run the mix's master (when one is set) over `sum`; without one the sum comes back as it is.
pub fn master_sum(m: &Mix, sum: Audio, cfg: &Value) -> Result<Mastered, String> {
    let loud = match &m.master {
        Some(ms) => ops::master_override(cfg, ms.loudness.as_ref(), ms.style.as_deref())?,
        None => None,
    };
    let Some(loud) = loud else { return Ok(Mastered { audio: sum, stats: None, target_lufs: None, ceiling_db: None }) };
    let p = ops::process(sum, &[], cfg, &json!({}), Some(&loud))?;
    Ok(Mastered { audio: p.audio, stats: p.ctx.master, target_lufs: p.ctx.lufs_target, ceiling_db: p.ctx.tp_target })
}

// ---- views for the mixer screen ----

#[derive(Debug, Clone, Serialize)]
pub struct ClipView {
    /// False when the take or variant is gone (the clip is kept but plays nothing).
    pub found: bool,
    /// Seconds the clip plays, and the fades it uses (crossfades included).
    pub length: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Length of the whole (edited) variant, for trimming.
    pub source_duration: f64,
    pub peaks: Vec<[f32; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MixView {
    pub duration: f64,
    pub peaks: Vec<[f32; 2]>,
    pub peak_db: f64,
    pub lufs: Option<f64>,
    pub true_peak_db: Option<f64>,
    pub master: Option<MasterStats>,
    /// Per track, per clip, in the mix's order.
    pub clips: Vec<Vec<ClipView>>,
    /// Clips whose source is missing, as "take vN".
    pub missing: Vec<String>,
    pub preview: String,
}

/// Peak buckets for a clip: about 20 per second, at least 32.
fn clip_buckets(len: usize, sr: u32) -> usize {
    ((len as f64 / sr as f64) * 20.0).clamp(32.0, 2000.0) as usize
}

pub fn clip_views(m: &Mix, srcs: &Sources, sr: u32) -> Vec<Vec<ClipView>> {
    let secs = |n: usize| n as f64 / sr as f64;
    m.tracks
        .iter()
        .map(|t| {
            t.clips
                .iter()
                .zip(place(t, sr, &src_lens(t, srcs)))
                .map(|(c, p)| match (srcs.get(&(c.take.clone(), c.variant)), p) {
                    (Some(a), Some(p)) => ClipView {
                        found: true,
                        length: secs(p.len),
                        fade_in: secs(p.fade_in),
                        fade_out: secs(p.fade_out),
                        source_duration: a.seconds(),
                        peaks: edit::peaks_of(&a.frames[p.from..p.from + p.len], clip_buckets(p.len, sr)),
                    },
                    (a, _) => ClipView {
                        found: a.is_some(),
                        length: 0.0,
                        fade_in: 0.0,
                        fade_out: 0.0,
                        source_duration: a.map_or(0.0, |a| a.seconds()),
                        peaks: vec![],
                    },
                })
                .collect()
        })
        .collect()
}

pub fn missing(m: &Mix, srcs: &Sources) -> Vec<String> {
    let mut out: Vec<String> = m
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| !srcs.contains_key(&(c.take.clone(), c.variant)))
        .map(|c| format!("{} v{}", c.take, c.variant))
        .collect();
    let mut seen = std::collections::HashSet::new();
    out.retain(|x| seen.insert(x.clone()));
    out
}

/// Render the mix, measure it and write the preview WAV. With `click`, the preview (only) gets
/// the metronome of the mix's tempo, added after the measurements.
pub fn mix_view(m: &Mix, srcs: &Sources, cfg: &Value, preview: (&Path, &str, u64), click: bool) -> Result<MixView, String> {
    let (out, master) = render_mix(m, srcs, cfg)?;
    let sr = out.sr;
    let (dir, key, rev) = preview;
    let (loud, written) = std::thread::scope(|s| {
        let loud = s.spawn(|| analyze::loudness(&out));
        let written = match m.tempo.as_ref().filter(|_| click) {
            Some(t) => {
                let mut heard = out.clone();
                metronome::add_clicks(&mut heard, t.bpm, t.beats_per_bar, t.offset);
                edit::write_preview(&heard, dir, key, rev)
            }
            None => edit::write_preview(&out, dir, key, rev),
        };
        (loud.join().expect("loudness thread"), written)
    });
    let loud = loud.unwrap_or_default();
    Ok(MixView {
        duration: out.seconds(),
        peaks: edit::peaks(&out, edit::PEAK_BUCKETS),
        peak_db: edit::sample_peak_db(&out),
        lufs: loud.lufs,
        true_peak_db: loud.true_peak_db,
        master,
        clips: clip_views(m, srcs, sr),
        missing: missing(m, srcs),
        preview: written?,
    })
}

// ---- sources ----

/// Render the MIDI tracks into `srcs` (at the clips' sample rate, or `MIDI_ONLY_SR`), through
/// `cache`; `bank(name)` loads a SoundFont and is only called when a part has to be rendered.
pub fn add_midi(m: &Mix, srcs: &mut Sources, cache: &midi::RenderCache, bank: impl Fn(Option<&str>) -> Result<Arc<rustysynth::SoundFont>, String>) -> Result<(), String> {
    let sr = m.tracks.iter().flat_map(|t| &t.clips).find_map(|c| srcs.get(&(c.take.clone(), c.variant))).map_or(MIDI_ONLY_SR, |a| a.sr);
    let tempo = tempo_or_default(m);
    for (ti, t) in m.tracks.iter().enumerate() {
        if let Some(p) = &t.midi {
            let a = cache.get(p, &tempo, sr, || bank(p.soundfont.as_deref()))?;
            srcs.insert(midi_key(ti), a);
        }
    }
    Ok(())
}

/// Edited variants kept for the mixer, newest last, bounded by total frames so a mix of long
/// takes does not hold every one in memory forever.
pub struct SourceCache {
    budget: usize,
    entries: Mutex<Vec<(PathBuf, Vec<EditOp>, Arc<Audio>)>>,
}

impl Default for SourceCache {
    fn default() -> Self {
        // about 380 MB of stereo f32: 8 four-minute tracks at 48 kHz
        Self { budget: 48_000 * 240 * 9, entries: Mutex::default() }
    }
}

impl SourceCache {
    pub fn with_budget(frames: usize) -> Self {
        Self { budget: frames, entries: Mutex::default() }
    }

    /// The variant at `path` with `ops` applied, decoded once while it stays in the budget.
    pub fn get(&self, path: &Path, ops: &[EditOp]) -> Result<Arc<Audio>, String> {
        {
            let mut e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = e.iter().position(|(p, o, _)| p == path && o == ops) {
                let hit = e.remove(i);
                let a = hit.2.clone();
                e.push(hit);
                return Ok(a);
            }
        }
        let a = audio::decode(path)?;
        let a = Arc::new(if ops.is_empty() { a } else { edit::render(&a, ops)? });
        let mut e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        e.push((path.to_path_buf(), ops.to_vec(), a.clone()));
        while e.len() > 1 && e.iter().map(|x| x.2.len()).sum::<usize>() > self.budget {
            e.remove(0);
        }
        Ok(a)
    }
}

/// Decode (or reuse) every source the mix names. `locate` gives a variant's file and take folder;
/// a clip whose take or variant is gone is left out and reported by `missing`.
pub fn load_sources(m: &Mix, cache: &SourceCache, locate: impl Fn(&str, i64) -> Option<(PathBuf, PathBuf)>) -> Result<Sources, String> {
    let mut srcs = Sources::new();
    for c in m.tracks.iter().flat_map(|t| &t.clips) {
        let key = (c.take.clone(), c.variant);
        if srcs.contains_key(&key) {
            continue;
        }
        let Some((file, dir)) = locate(&c.take, c.variant) else { continue };
        if !file.is_file() {
            continue;
        }
        let ops = edit::load_ops(&dir, c.variant);
        srcs.insert(key, cache.get(&file, &ops)?);
    }
    Ok(srcs)
}

// ---- saved mixes: <workspace>/mixes/<id>.json, exports in <workspace>/mixes/<id>/ ----

pub fn mixes_dir(ws: &Path) -> PathBuf {
    ws.join("mixes")
}

/// Where a mix's saved versions live (E5, see `studio::versions`).
pub fn versions_dir(ws: &Path, id: &str) -> Result<PathBuf, String> {
    check_id(id)?;
    Ok(mixes_dir(ws).join(format!("{id}.versions")))
}

/// What the version list shows about a mix.
pub fn summary(m: &Mix) -> Value {
    json!({"tracks": m.tracks.len(), "clips": m.tracks.iter().map(|t| t.clips.len()).sum::<usize>()})
}

fn check_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok { Ok(()) } else { Err(format!("bad mix id '{id}'")) }
}

fn new_id(ws: &Path) -> String {
    let base = format!("mix-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let (mut id, mut n) = (base.clone(), 2);
    while mixes_dir(ws).join(format!("{id}.json")).exists() {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Save a mix (giving it an id when it has none) and return it as saved.
pub fn save(ws: &Path, m: &Mix) -> Result<Mix, String> {
    validate(m)?;
    let mut m = m.clone();
    if m.id.is_empty() {
        m.id = new_id(ws);
    }
    check_id(&m.id)?;
    if load(ws, &m.id).is_ok_and(|old| old == m) {
        return Ok(m); // unchanged: keep the file's modified time (the list is sorted by it)
    }
    let dir = mixes_dir(ws);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    write_json(&dir.join(format!("{}.json", m.id)), &json!(m)).map_err(|e| format!("cannot save the mix: {e}"))?;
    Ok(m)
}

pub fn load(ws: &Path, id: &str) -> Result<Mix, String> {
    check_id(id)?;
    let v = read_json(&mixes_dir(ws).join(format!("{id}.json")))?.ok_or_else(|| format!("unknown mix '{id}'"))?;
    let mut m: Mix = serde_json::from_value(v).map_err(|e| format!("mix '{id}' is unreadable: {e}"))?;
    m.id = id.to_string();
    Ok(m)
}

/// Saved mixes, newest change first: id, name, track count, modified time.
pub fn list(ws: &Path) -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(mixes_dir(ws)) else { return vec![] };
    let mut out: Vec<(std::time::SystemTime, Value)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension()? != "json" {
                return None;
            }
            let id = p.file_stem()?.to_string_lossy().into_owned();
            let m = load(ws, &id).ok()?;
            let modified = e.metadata().and_then(|md| md.modified()).ok()?;
            let when: chrono::DateTime<chrono::Local> = modified.into();
            Some((modified, json!({"id": id, "name": m.name, "tracks": m.tracks.len(), "modified": when.format("%Y-%m-%dT%H:%M:%S").to_string()})))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|x| x.1).collect()
}

/// Move a mix (and its export folder) to `<workspace>/trash`.
pub fn delete(ws: &Path, id: &str) -> Result<bool, String> {
    check_id(id)?;
    let file = mixes_dir(ws).join(format!("{id}.json"));
    if !file.exists() {
        return Ok(false);
    }
    super::pipeline::move_to_trash(ws, &file).map_err(|e| e.to_string())?;
    for dir in [mixes_dir(ws).join(id), mixes_dir(ws).join(format!("{id}.versions"))] {
        if dir.exists() {
            super::pipeline::move_to_trash(ws, &dir).map_err(|e| e.to_string())?;
        }
    }
    Ok(true)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExportInput {
    /// File name base; defaults to the mix name.
    pub name: Option<String>,
    /// Formats for the mix; default `postprocess.export_formats`.
    pub formats: Option<Vec<String>>,
    /// Also write one file per audible track (in the first format, without the master).
    #[serde(default)]
    pub stems: bool,
}

/// Write the mix (and stems) into `<workspace>/mixes/<id>/`.
pub fn export(ws: &Path, m: &Mix, srcs: &Sources, cfg: &Value, input: &ExportInput) -> Result<Value, String> {
    check_id(&m.id)?;
    let lost = missing(m, srcs);
    if !lost.is_empty() {
        return Err(format!("some clips have no audio: {}", lost.join(", ")));
    }
    let formats: Vec<String> = input.formats.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| {
        cfg["postprocess"]["export_formats"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(String::from)).collect()
    });
    let Some(first) = formats.first().cloned() else { return Err("no export format".into()) };
    if let Some(bad) = formats.iter().find(|f| !audio::FORMATS.contains(&f.as_str())) {
        return Err(format!("unknown export format '{bad}'. Known: {}", audio::FORMATS.join(", ")));
    }
    let title = input.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| if m.name.trim().is_empty() { m.id.clone() } else { m.name.clone() });
    let base = slugify(&title, 80);
    let base = if base.is_empty() { m.id.clone() } else { base };
    let dir = mixes_dir(ws).join(&m.id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let tags = Tags { title: title.clone(), comment: "nusic-studio | mix".into() };

    let (out, master) = render_mix(m, srcs, cfg)?;
    let mut files = vec![];
    for fmt in &formats {
        let name = format!("{base}.{}", audio::extension(fmt));
        audio::encode(&out, &dir.join(&name), fmt, &tags)?;
        files.push(name);
    }
    // loudness of what was written (a lossy codec moves the peak)
    let loud = audio::decode(&dir.join(&files[0])).and_then(|w| analyze::loudness(&w)).unwrap_or_default();
    drop(out);

    let mut stems = vec![];
    if input.stems {
        for (ti, on) in audible(m).into_iter().enumerate() {
            let t = &m.tracks[ti];
            if !on || (t.clips.is_empty() && midi_src(srcs, ti, t).is_none_or(|a| a.is_empty())) {
                continue;
            }
            let a = render_track(m, ti, srcs)?;
            let label = slugify(&t.name, 40);
            let name = format!("{base}-{:02}{}{}.{}", ti + 1, if label.is_empty() { "" } else { "-" }, label, audio::extension(&first));
            let stem_tags = Tags { title: format!("{title} · {}", if t.name.is_empty() { format!("{}", ti + 1) } else { t.name.clone() }), comment: tags.comment.clone() };
            audio::encode(&a, &dir.join(&name), &first, &stem_tags)?;
            stems.push(name);
        }
    }
    Ok(json!({
        "dir": dir.to_string_lossy(), "files": files, "stems": stems,
        "lufs": loud.lufs, "true_peak_db": loud.true_peak_db, "master": master,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 1000;

    fn dc(secs: f64, v: f32) -> Arc<Audio> {
        Arc::new(Audio { sr: SR, frames: vec![[v, v]; (secs * SR as f64) as usize] })
    }

    fn clip(take: &str, start: f64) -> Clip {
        Clip { take: take.into(), variant: 1, start, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 }
    }

    fn track(clips: Vec<Clip>) -> Track {
        Track { name: String::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, eq: None, fx: None, midi: None, plugins: vec![], automation: vec![], clips }
    }

    fn mix(tracks: Vec<Track>) -> Mix {
        Mix { id: "m".into(), name: "m".into(), tracks, master: None, tempo: None, loop_range: None, pending: vec![], key: None, chords: vec![] }
    }

    fn srcs(items: &[(&str, Arc<Audio>)]) -> Sources {
        items.iter().map(|(k, a)| ((k.to_string(), 1), a.clone())).collect()
    }

    #[test]
    fn tracks_add_up_and_clips_land_where_they_start() {
        let s = srcs(&[("a", dc(2.0, 0.25)), ("b", dc(1.0, 0.5))]);
        let m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![clip("b", 1.5)])]);
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.len(), 2500, "ends where the last clip ends");
        assert_eq!(out.frames[1000], [0.25, 0.25]);
        assert_eq!(out.frames[1600], [0.75, 0.75], "both tracks play here");
        assert_eq!(out.frames[2200], [0.5, 0.5]);
    }

    #[test]
    fn solo_wins_over_mute_and_muting_keeps_the_length() {
        let s = srcs(&[("a", dc(1.0, 0.25)), ("b", dc(3.0, 0.5))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![clip("b", 0.0)])]);
        m.tracks[1].mute = true;
        let out = render_sum(&m, &s).unwrap();
        assert_eq!((out.len(), out.frames[10][0], out.frames[2000][0]), (3000, 0.25, 0.0));
        m.tracks[1].solo = true;
        assert_eq!(audible(&m), vec![false, true]);
        assert_eq!(render_sum(&m, &s).unwrap().frames[10][0], 0.5);
    }

    #[test]
    fn gain_and_balance_apply_per_track_and_per_clip() {
        let s = srcs(&[("a", dc(1.0, 0.5))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)])]);
        m.tracks[0].gain_db = -6.0206;
        m.tracks[0].clips[0].gain_db = -6.0206;
        m.tracks[0].pan = 0.5;
        let f = render_sum(&m, &s).unwrap().frames[100];
        assert!((f[0] - 0.0625).abs() < 1e-4, "left is halved by the balance: {f:?}");
        assert!((f[1] - 0.125).abs() < 1e-4, "right keeps unity: {f:?}");
        assert_eq!(balance(0.0), (1.0, 1.0));
        assert_eq!(balance(-1.0), (1.0, 0.0));
    }

    #[test]
    fn track_eq_shapes_only_its_own_track_and_is_checked() {
        let s = srcs(&[("a", dc(2.0, 0.5)), ("b", dc(2.0, 0.25))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![clip("b", 0.0)])]);
        // a low cut removes track 1's constant level; track 2 still plays
        m.tracks[0].eq = Some(EqSettings { low_cut_hz: 40.0, ..Default::default() });
        m.tracks[0].gain_db = 6.0;
        let out = render_sum(&m, &s).unwrap();
        assert!((out.frames[1900][0] - 0.25).abs() < 0.01, "{:?}", out.frames[1900]);
        m.tracks[0].eq = Some(EqSettings::default());
        assert!((render_sum(&m, &s).unwrap().frames[1900][0] - (0.5 * 1.9953 + 0.25)).abs() < 1e-3, "a flat EQ is skipped");
        m.tracks[0].eq = Some(EqSettings { mid_db: 30.0, ..Default::default() });
        assert!(validate(&m).is_err());
        let saved = serde_json::to_value(mix(vec![track(vec![])])).unwrap();
        assert!(saved["tracks"][0].get("eq").is_none(), "mixes without EQ keep their E3 shape");
    }

    #[test]
    fn track_effects_run_after_the_eq_on_their_own_track_and_are_checked() {
        let s = srcs(&[("a", dc(1.0, 0.25)), ("b", dc(1.0, 0.25))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![clip("b", 0.0)])]);
        m.tracks[0].fx = Some(Effects { delay: Some(effects::Delay { time_ms: 500.0, feedback: 0.0, mix: 1.0, ping_pong: false, high_cut_hz: 0.0 }), ..Default::default() });
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.frames[100], [0.5, 0.5], "before the echo: both dry tracks");
        assert_eq!(out.frames[700], [0.75, 0.75], "track 1's echo adds to it, track 2 has none");
        m.tracks[0].fx = Some(Effects { reverb: Some(effects::Reverb { size: 2.0, damping: 0.5, mix: 0.2, predelay_ms: 0.0, width: 1.0 }), ..Default::default() });
        assert!(validate(&m).is_err());
    }

    #[test]
    fn track_automation_runs_on_the_mix_timeline_and_is_checked() {
        let s = srcs(&[("a", dc(2.0, 0.5)), ("b", dc(4.0, 0.25))]);
        // track 1's clip starts at 2 s; its automation drops to silence at 3 s on the mix timeline
        let mut m = mix(vec![track(vec![clip("a", 2.0)]), track(vec![clip("b", 0.0)])]);
        m.tracks[0].automation = vec![Point { t: 2.0, db: 0.0 }, Point { t: 3.0, db: -60.0 }];
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.frames[2000][0], 0.5 + 0.25);
        assert!((out.frames[3500][0] - 0.25).abs() < 1e-3, "{:?}", out.frames[3500]);
        assert_eq!(out.frames[500][0], 0.25, "track 2 has no automation");
        m.tracks[0].automation = vec![Point { t: 1.0, db: 0.0 }, Point { t: 0.5, db: 0.0 }];
        assert!(validate(&m).is_err());
        let saved = serde_json::to_value(mix(vec![track(vec![])])).unwrap();
        assert!(saved["tracks"][0].get("automation").is_none(), "mixes without automation keep their shape");
    }

    #[test]
    fn offset_and_length_trim_the_source() {
        let mut ramp = Audio { sr: SR, frames: vec![] };
        ramp.frames = (0..3000).map(|i| [i as f32 / 3000.0; 2]).collect();
        let s = srcs(&[("a", Arc::new(ramp))]);
        let mut m = mix(vec![track(vec![clip("a", 1.0)])]);
        m.tracks[0].clips[0].offset = 2.0;
        m.tracks[0].clips[0].length = Some(0.5);
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.len(), 1500);
        assert_eq!(out.frames[999], [0.0, 0.0]);
        assert_eq!(out.frames[1000][0], 2000.0 / 3000.0);
    }

    #[test]
    fn overlapping_clips_crossfade_with_steady_power() {
        let s = srcs(&[("a", dc(4.0, 0.5)), ("b", dc(4.0, 0.5))]);
        let m = mix(vec![track(vec![clip("b", 3.0), clip("a", 0.0)])]);
        let p = place(&m.tracks[0], SR, &[Some(4000), Some(4000)]);
        assert_eq!((p[0].as_ref().unwrap().fade_in, p[1].as_ref().unwrap().fade_out), (1000, 1000), "the overlap is 1 s");
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.len(), 7000);
        assert_eq!(out.frames[2999][0], 0.5, "before the overlap");
        // equal-power: the gains satisfy sin² + cos² = 1 across the overlap
        let mid = out.frames[3500][0] / 0.5;
        assert!((mid - 2f32.sqrt()).abs() < 0.01, "sin + cos at the middle is √2, got {mid}");
        assert!((out.frames[3000][0] - 0.5).abs() < 1e-3 && (out.frames[3999][0] - 0.5).abs() < 1e-3, "edges meet at unity");
    }

    #[test]
    fn own_fades_longer_than_the_overlap_are_kept() {
        let mut t = track(vec![clip("a", 0.0), clip("b", 3.5)]);
        t.clips[1].fade_in = 1.0;
        let p = place(&t, SR, &[Some(4000), Some(4000)]);
        assert_eq!(p[1].as_ref().unwrap().fade_in, 1000);
        assert_eq!(p[0].as_ref().unwrap().fade_out, 500);
    }

    #[test]
    fn missing_sources_are_skipped_and_reported() {
        let s = srcs(&[("a", dc(1.0, 0.5))]);
        let m = mix(vec![track(vec![clip("a", 0.0), clip("gone", 5.0)])]);
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.len(), 1000);
        assert_eq!(missing(&m, &s), vec!["gone v1"]);
        let views = clip_views(&m, &s, SR);
        assert!(views[0][0].found && !views[0][1].found);
        assert!(render_sum(&mix(vec![track(vec![clip("gone", 0.0)])]), &s).is_err(), "nothing to play");
    }

    #[test]
    fn stems_line_up_with_the_mix() {
        let s = srcs(&[("a", dc(1.0, 0.25)), ("b", dc(1.0, 0.5))]);
        let m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![clip("b", 2.0)])]);
        let a = render_track(&m, 0, &s).unwrap();
        let b = render_track(&m, 1, &s).unwrap();
        let sum = render_sum(&m, &s).unwrap();
        assert_eq!((a.len(), b.len()), (sum.len(), sum.len()));
        assert!(sum.frames.iter().zip(a.frames.iter().zip(&b.frames)).all(|(s, (x, y))| s[0] == x[0] + y[0]));
    }

    #[test]
    fn bad_mixes_are_refused() {
        let ok = mix(vec![track(vec![clip("a", 0.0)])]);
        assert!(validate(&ok).is_ok());
        let mut m = ok.clone();
        m.tracks = vec![track(vec![]); 9];
        assert!(validate(&m).is_err());
        let mut m = ok.clone();
        m.tracks[0].pan = 1.5;
        assert!(validate(&m).is_err());
        let mut m = ok.clone();
        m.tracks[0].gain_db = 20.0;
        assert!(validate(&m).is_err());
        let mut m = ok.clone();
        m.tracks[0].clips[0].take = "../x".into();
        assert!(validate(&m).is_err());
        let mut m = ok.clone();
        m.tracks[0].clips[0].start = f64::NAN;
        assert!(validate(&m).is_err());
        let mut m = ok;
        m.tracks[0].clips[0].length = Some(0.0);
        assert!(validate(&m).is_err());
    }

    #[test]
    fn mixes_save_list_load_and_go_to_trash() {
        let ws = std::env::temp_dir().join(format!("nusic-mix-{}", std::process::id()));
        let mut m = mix(vec![track(vec![clip("a", 1.0)])]);
        m.id.clear();
        m.name = "夜曲".into();
        let saved = save(&ws, &m).unwrap();
        assert!(saved.id.starts_with("mix-"));
        assert_eq!(load(&ws, &saved.id).unwrap(), saved);
        assert_eq!(list(&ws)[0]["name"], "夜曲");
        assert!(load(&ws, "../etc").is_err());
        assert!(delete(&ws, &saved.id).unwrap());
        assert!(list(&ws).is_empty());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn export_writes_the_mix_and_one_stem_per_audible_track() {
        let ws = std::env::temp_dir().join(format!("nusic-mixexp-{}", std::process::id()));
        let tone = |f: f64| {
            Arc::new(Audio {
                sr: 48000,
                frames: (0..48000).map(|i| [(0.2 * (2.0 * std::f64::consts::PI * f * i as f64 / 48000.0).sin()) as f32; 2]).collect(),
            })
        };
        let s = srcs(&[("a", tone(220.0)), ("b", tone(330.0))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![clip("b", 0.5)]), track(vec![])]);
        m.tracks[0].name = "Pad".into();
        m.tracks[1].mute = true;
        let cfg = json!({"postprocess": {"export_formats": ["wav"], "sample_rate": 48000}});
        let r = export(&ws, &m, &s, &cfg, &ExportInput { name: Some("My Mix".into()), formats: None, stems: true }).unwrap();
        assert_eq!(r["files"], json!(["my-mix.wav"]));
        assert_eq!(r["stems"], json!(["my-mix-01-pad.wav"]), "muted and empty tracks get no stem");
        let written = audio::decode(&mixes_dir(&ws).join("m").join("my-mix.wav")).unwrap();
        assert_eq!(written.len(), 72000);
        assert!(r["lufs"].as_f64().is_some());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn tempo_and_loop_round_trip_and_are_checked() {
        let ws = std::env::temp_dir().join(format!("nusic-mixtempo-{}", std::process::id()));
        let mut m = mix(vec![track(vec![clip("a", 0.0)])]);
        m.tempo = Some(Tempo { bpm: 92.5, beats_per_bar: 3, offset: 0.4 });
        m.loop_range = Some([2.0, 6.0]);
        let saved = save(&ws, &m).unwrap();
        assert_eq!(load(&ws, &saved.id).unwrap(), saved);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(mixes_dir(&ws).join(format!("{}.json", saved.id))).unwrap()).unwrap();
        assert_eq!(raw["loop"], json!([2.0, 6.0]));
        // an older mix file without them still reads
        let old: Mix = serde_json::from_value(json!({"id": "x", "tracks": []})).unwrap();
        assert_eq!((old.tempo, old.loop_range), (None, None));
        let t: Tempo = serde_json::from_value(json!({"bpm": 120})).unwrap();
        assert_eq!((t.beats_per_bar, t.offset), (4, 0.0));
        for bad in [Tempo { bpm: 5.0, beats_per_bar: 4, offset: 0.0 }, Tempo { bpm: 120.0, beats_per_bar: 0, offset: 0.0 }, Tempo { bpm: 120.0, beats_per_bar: 4, offset: f64::NAN }] {
            let mut b = mix(vec![]);
            b.tempo = Some(bad);
            assert!(validate(&b).is_err());
        }
        let mut b = mix(vec![]);
        b.loop_range = Some([3.0, 3.0]);
        assert!(validate(&b).is_err());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn key_and_chord_track_round_trip_and_are_checked() {
        use super::super::chords::ChordMark;
        let ws = std::env::temp_dir().join(format!("nusic-mixchords-{}", std::process::id()));
        let mut m = mix(vec![track(vec![clip("a", 0.0)])]);
        m.key = Some("A minor".into());
        m.chords = vec![ChordMark { beat: 0.0, name: "Am".into() }, ChordMark { beat: 4.0, name: "F/A".into() }];
        let saved = save(&ws, &m).unwrap();
        assert_eq!(load(&ws, &saved.id).unwrap(), saved);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(mixes_dir(&ws).join(format!("{}.json", saved.id))).unwrap()).unwrap();
        assert_eq!(raw["chords"][1], json!({"beat": 4.0, "name": "F/A"}));
        // older files have neither; a mix without them writes neither
        let old: Mix = serde_json::from_value(json!({"id": "x", "tracks": []})).unwrap();
        assert!(old.key.is_none() && old.chords.is_empty());
        let plain = serde_json::to_value(mix(vec![])).unwrap();
        assert!(plain.get("chords").is_none() && plain.get("key").is_none());
        let mut b = mix(vec![]);
        b.key = Some("H minor".into());
        assert!(validate(&b).is_err());
        let mut b = mix(vec![]);
        b.chords = vec![ChordMark { beat: 0.0, name: "Cmaj13#11".into() }];
        assert!(validate(&b).is_err());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn the_metronome_is_in_the_preview_only() {
        let dir = std::env::temp_dir().join(format!("nusic-mixclick-{}", std::process::id()));
        let s = srcs(&[("a", Arc::new(Audio { sr: 48000, frames: vec![[0.0, 0.0]; 96000] }))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)])]);
        m.tempo = Some(Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 });
        let cfg = json!({});
        let plain = mix_view(&m, &s, &cfg, (&dir, "k", 1), false).unwrap();
        let clicked = mix_view(&m, &s, &cfg, (&dir, "k", 2), true).unwrap();
        let heard = audio::decode(Path::new(&clicked.preview)).unwrap();
        assert!(heard.frames.iter().any(|f| f[0].abs() > 0.1), "the preview clicks");
        assert_eq!((clicked.peak_db, clicked.lufs), (plain.peak_db, plain.lufs), "readouts are of the mix alone");
        assert!(render_mix(&m, &s, &cfg).unwrap().0.frames.iter().all(|f| f[0] == 0.0), "export renders no click");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn midi_tracks_play_their_rendered_audio_and_are_checked() {
        // a stand-in for the synth: the "rendered" MIDI of track 1 is a 1.5 s DC level
        let mut s = srcs(&[("a", dc(1.0, 0.25))]);
        let mut m = mix(vec![track(vec![clip("a", 0.0)]), track(vec![])]);
        m.tracks[1].midi = Some(MidiPart::default());
        s.insert(midi_key(1), dc(1.5, 0.5));
        let out = render_sum(&m, &s).unwrap();
        assert_eq!(out.len(), 1500, "the MIDI track's length counts");
        assert_eq!(out.frames[500], [0.75, 0.75]);
        assert_eq!(out.frames[1200], [0.5, 0.5]);
        assert_eq!(render_track(&m, 1, &s).unwrap().frames[1200], [0.5, 0.5], "MIDI stems render too");
        // only MIDI: its sample rate is the mix's
        let only = mix(vec![Track { midi: Some(MidiPart::default()), ..track(vec![]) }]);
        let mut s2 = Sources::new();
        s2.insert(midi_key(0), dc(1.0, 0.1));
        assert_eq!(render_sum(&only, &s2).unwrap().sr, SR);
        // a MIDI track with clips, or a bad note, is refused
        let mut bad = mix(vec![track(vec![clip("a", 0.0)])]);
        bad.tracks[0].midi = Some(MidiPart::default());
        assert!(validate(&bad).is_err());
        let mut bad2 = mix(vec![track(vec![])]);
        bad2.tracks[0].midi = Some(MidiPart { notes: vec![midi::Note { pitch: 200, start: 0.0, length: 1.0, velocity: 90 }], ..Default::default() });
        assert!(validate(&bad2).is_err());
    }

    #[test]
    fn add_midi_renders_through_the_cache_only_when_needed() {
        let mut m = mix(vec![track(vec![])]);
        m.tracks[0].midi = Some(MidiPart::default());
        let mut s = Sources::new();
        add_midi(&m, &mut s, &midi::RenderCache::default(), |_| Err("an empty part needs no bank".into())).unwrap();
        assert!(s[&midi_key(0)].is_empty());
        m.tracks[0].midi.as_mut().unwrap().notes.push(midi::Note { pitch: 60, start: 0.0, length: 1.0, velocity: 90 });
        let e = add_midi(&m, &mut Sources::new(), &midi::RenderCache::default(), |_| Err("no bank".into())).unwrap_err();
        assert_eq!(e, "no bank");
    }

    #[test]
    fn the_source_cache_stays_within_its_budget() {
        let dir = std::env::temp_dir().join(format!("nusic-mixcache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = Audio { sr: 48000, frames: vec![[0.1, 0.1]; 48000] };
        let (p1, p2) = (dir.join("1.wav"), dir.join("2.wav"));
        audio::encode(&a, &p1, "wav", &Tags::default()).unwrap();
        audio::encode(&a, &p2, "wav", &Tags::default()).unwrap();
        let c = SourceCache::with_budget(60000);
        let x = c.get(&p1, &[]).unwrap();
        assert!(Arc::ptr_eq(&x, &c.get(&p1, &[]).unwrap()), "second call is a hit");
        let cut = c.get(&p1, &[EditOp::Delete { start: 0.0, end: 0.5 }]).unwrap();
        assert_eq!(cut.len(), 24000, "the saved edits are applied");
        c.get(&p2, &[]).unwrap();
        assert!(!Arc::ptr_eq(&x, &c.get(&p1, &[]).unwrap()), "the oldest entry was evicted");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

