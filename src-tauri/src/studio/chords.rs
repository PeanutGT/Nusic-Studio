//! Chord track and scale assist (milestone H2).
//!
//! A mix may carry a key and a chord track: chord names at beat positions on the E6b grid
//! (beat 0 = the first bar, like MIDI notes). A chord lasts until the next one; the last one
//! lasts to the end of its bar (at least to the next bar line). "N.C." (no chord) ends a chord
//! early.
//!
//! Everything here is pure: chord-name parsing, keys and their diatonic chords, preset
//! progressions rendered in a key, accompaniment patterns (block chords, arpeggio, bass root) as
//! MIDI notes that all belong to their chord, and a chord suggestion that matches each bar's
//! pitch-class energy (from the mix audio and its MIDI notes) against the key's diatonic triads.

use super::midi::{MAX_BEAT, MidiPart, Note};
use super::mix::Tempo;
use serde::{Deserialize, Serialize};

/// Most chords in one mix.
pub const MAX_CHORDS: usize = 1024;
/// Longest stretch a suggestion covers.
pub const MAX_BARS: usize = 1024;
/// Written for a bar without a chord.
pub const NO_CHORD: &str = "N.C.";

const SHARP: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
const FLAT: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];
/// The names key detection uses (E5): "Eb Major", "C# minor".
const KEY_NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

/// A chord name at a beat of the mix grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChordMark {
    /// Beats from the first bar.
    pub beat: f64,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Major,
    Minor,
    Dom7,
    Maj7,
    Min7,
    Dim,
    Dim7,
    HalfDim7,
    Aug,
    Sus2,
    Sus4,
}

impl Quality {
    /// Semitones above the root.
    pub fn intervals(self) -> &'static [u8] {
        match self {
            Quality::Major => &[0, 4, 7],
            Quality::Minor => &[0, 3, 7],
            Quality::Dom7 => &[0, 4, 7, 10],
            Quality::Maj7 => &[0, 4, 7, 11],
            Quality::Min7 => &[0, 3, 7, 10],
            Quality::Dim => &[0, 3, 6],
            Quality::Dim7 => &[0, 3, 6, 9],
            Quality::HalfDim7 => &[0, 3, 6, 10],
            Quality::Aug => &[0, 4, 8],
            Quality::Sus2 => &[0, 2, 7],
            Quality::Sus4 => &[0, 5, 7],
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Quality::Major => "",
            Quality::Minor => "m",
            Quality::Dom7 => "7",
            Quality::Maj7 => "maj7",
            Quality::Min7 => "m7",
            Quality::Dim => "dim",
            Quality::Dim7 => "dim7",
            Quality::HalfDim7 => "m7b5",
            Quality::Aug => "aug",
            Quality::Sus2 => "sus2",
            Quality::Sus4 => "sus4",
        }
    }

    fn from_intervals(iv: &[u8]) -> Option<Quality> {
        use Quality::*;
        [Major, Minor, Dom7, Maj7, Min7, Dim, Dim7, HalfDim7, Aug, Sus2, Sus4].into_iter().find(|q| q.intervals() == iv)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    /// Pitch class of the root, C = 0.
    pub root: u8,
    pub quality: Quality,
    /// Slash bass ("C/E"): a pitch class played under the chord.
    pub bass: Option<u8>,
}

impl Chord {
    /// Pitch classes that belong to the chord (the slash bass included), each once, root first.
    pub fn pitch_classes(&self) -> Vec<u8> {
        let mut pcs: Vec<u8> = self.quality.intervals().iter().map(|i| (self.root + i) % 12).collect();
        if let Some(b) = self.bass.filter(|b| !pcs.contains(b)) {
            pcs.push(b);
        }
        pcs
    }

    /// The note the bass plays: the slash bass, else the root.
    pub fn bass_pc(&self) -> u8 {
        self.bass.unwrap_or(self.root)
    }

    /// Name spelled with sharps or flats.
    pub fn name(&self, flats: bool) -> String {
        let n = |pc: u8| if flats { FLAT[pc as usize] } else { SHARP[pc as usize] };
        let mut s = format!("{}{}", n(self.root), self.quality.suffix());
        if let Some(b) = self.bass {
            s.push('/');
            s.push_str(n(b));
        }
        s
    }
}

/// Read a note name at the start of `s` ("C", "F#", "Bb", "E♭"): its pitch class and the rest.
fn note_prefix(s: &str) -> Option<(u8, &str)> {
    let mut chars = s.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut rest = &s[1..];
    let mut pc = base;
    loop {
        if let Some(r) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
            pc += 1;
            rest = r;
        } else if let Some(r) = rest.strip_prefix('♭') {
            pc -= 1;
            rest = r;
        } else if rest.starts_with('b') && !rest.starts_with("b5") {
            // "Bb", "Ebm7" — but "Cm7b5" is handled by the quality, which never starts with b
            pc -= 1;
            rest = &rest[1..];
        } else {
            break;
        }
    }
    Some((pc.rem_euclid(12) as u8, rest))
}

/// Parse a chord name: root (C, C#, Db…), quality (none, m, 7, maj7, m7, dim, dim7, m7b5, aug,
/// sus2, sus4 and common spellings: min, -, M7, Δ7, °, ø, +, sus) and an optional slash bass.
/// `Ok(None)` is "N.C." (no chord).
pub fn parse(name: &str) -> Result<Option<Chord>, String> {
    let s = name.trim();
    if s.is_empty() {
        return Err("empty chord name".into());
    }
    if matches!(s.to_ascii_uppercase().as_str(), "N.C." | "NC" | "N.C" | "-") {
        return Ok(None);
    }
    let bad = || format!("cannot read the chord name '{s}'");
    let (body, bass) = match s.split_once('/') {
        Some((b, bass)) => {
            let (pc, rest) = note_prefix(bass.trim()).ok_or_else(bad)?;
            if !rest.is_empty() {
                return Err(bad());
            }
            (b, Some(pc))
        }
        None => (s, None),
    };
    let (root, q) = note_prefix(body).ok_or_else(bad)?;
    let quality = match q {
        "" | "maj" | "M" | "major" => Quality::Major,
        "m" | "min" | "-" | "minor" => Quality::Minor,
        "7" | "dom7" => Quality::Dom7,
        "maj7" | "M7" | "Δ7" | "Δ" | "ma7" => Quality::Maj7,
        "m7" | "min7" | "-7" => Quality::Min7,
        "dim" | "°" | "o" => Quality::Dim,
        "dim7" | "°7" | "o7" => Quality::Dim7,
        "m7b5" | "ø" | "ø7" | "min7b5" | "-7b5" => Quality::HalfDim7,
        "aug" | "+" => Quality::Aug,
        "sus2" => Quality::Sus2,
        "sus4" | "sus" => Quality::Sus4,
        _ => return Err(bad()),
    };
    Ok(Some(Chord { root, quality, bass: bass.filter(|b| *b != root) }))
}

/// A key: tonic and mode (natural minor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub tonic: u8,
    pub minor: bool,
}

const MAJOR_SCALE: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
const MINOR_SCALE: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];

impl Key {
    /// "C Major", "A minor" (E5's spelling); also "Am", "F# min", "Bb".
    pub fn parse(s: &str) -> Result<Key, String> {
        let t = s.trim();
        let (tonic, rest) = note_prefix(t).ok_or_else(|| format!("cannot read the key '{t}'"))?;
        let minor = match rest.trim() {
            "" | "Major" | "major" | "maj" | "M" => false,
            "minor" | "Minor" | "min" | "m" => true,
            _ => return Err(format!("cannot read the key '{t}'")),
        };
        Ok(Key { tonic, minor })
    }

    /// The canonical name, as key detection writes it.
    pub fn name(&self) -> String {
        format!("{} {}", KEY_NAMES[self.tonic as usize], if self.minor { "minor" } else { "Major" })
    }

    /// Pitch classes of the scale, tonic first.
    pub fn scale(&self) -> [u8; 7] {
        let s = if self.minor { MINOR_SCALE } else { MAJOR_SCALE };
        s.map(|i| (self.tonic + i) % 12)
    }

    /// Flat keys spell their chords with flats (F, Bb, Eb… major; D, G, C… minor).
    pub fn uses_flats(&self) -> bool {
        let major_tonic = if self.minor { (self.tonic + 3) % 12 } else { self.tonic };
        matches!(major_tonic, 5 | 10 | 3 | 8 | 1 | 6)
    }

    /// The chord built on scale degree `d` (0 = tonic) from scale tones: a triad, or with
    /// `seventh` a seventh chord.
    pub fn diatonic(&self, d: usize, seventh: bool) -> Chord {
        let s = self.scale();
        let root = s[d % 7];
        let steps: &[usize] = if seventh { &[0, 2, 4, 6] } else { &[0, 2, 4] };
        let iv: Vec<u8> = steps.iter().map(|k| (s[(d + k) % 7] + 12 - root) % 12).collect();
        Chord { root, quality: Quality::from_intervals(&iv).expect("diatonic chords are triads or sevenths"), bass: None }
    }

    pub fn spell(&self, c: &Chord) -> String {
        c.name(self.uses_flats())
    }
}

/// A preset progression rendered in a key: one chord per bar.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Preset {
    pub id: &'static str,
    /// Roman numerals, for display.
    pub roman: &'static str,
    pub chords: Vec<String>,
}

pub const PRESET_IDS: [&str; 5] = ["pop", "pop-minor", "ii-v-i", "fifties", "blues"];

/// The preset progressions in `key`, from the key's own chords (so in a minor key I–V–vi–IV
/// becomes i–v–VI–iv). ii–V–I uses diatonic sevenths; the 12-bar blues uses dominant sevenths
/// on I, IV and V (minor sevenths on i and iv in a minor key).
pub fn presets(key: &Key) -> Vec<Preset> {
    let tri = |ds: &[usize]| ds.iter().map(|&d| key.spell(&key.diatonic(d, false))).collect::<Vec<_>>();
    let sev = |ds: &[usize]| ds.iter().map(|&d| key.spell(&key.diatonic(d, true))).collect::<Vec<_>>();
    let s = key.scale();
    let blues_chord = |d: usize| {
        let q = if key.minor && d != 4 { Quality::Min7 } else { Quality::Dom7 };
        key.spell(&Chord { root: s[d], quality: q, bass: None })
    };
    let minor = key.minor;
    vec![
        Preset { id: "pop", roman: if minor { "i–v–VI–iv" } else { "I–V–vi–IV" }, chords: tri(&[0, 4, 5, 3]) },
        Preset { id: "pop-minor", roman: if minor { "VI–iv–i–v" } else { "vi–IV–I–V" }, chords: tri(&[5, 3, 0, 4]) },
        Preset { id: "ii-v-i", roman: if minor { "iiø7–v7–i7–i7" } else { "ii7–V7–Imaj7–Imaj7" }, chords: sev(&[1, 4, 0, 0]) },
        Preset { id: "fifties", roman: if minor { "i–VI–iv–v" } else { "I–vi–IV–V" }, chords: tri(&[0, 5, 3, 4]) },
        Preset {
            id: "blues",
            roman: if minor { "12 小節藍調（i7–iv7–V7）" } else { "12 小節藍調（I7–IV7–V7）" },
            chords: [0, 3, 0, 0, 3, 3, 0, 0, 4, 3, 0, 4].iter().map(|&d| blues_chord(d)).collect(),
        },
    ]
}

/// What the chord editor and the piano roll need to know about a key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyInfo {
    pub key: String,
    /// Chord names in this key are spelled with flats.
    pub flats: bool,
    /// Pitch classes of the scale, tonic first.
    pub scale: Vec<u8>,
    /// Diatonic triads and seventh chords, degree I first.
    pub triads: Vec<String>,
    pub sevenths: Vec<String>,
    pub presets: Vec<Preset>,
}

pub fn key_info(key: &Key) -> KeyInfo {
    KeyInfo {
        key: key.name(),
        flats: key.uses_flats(),
        scale: key.scale().to_vec(),
        triads: (0..7).map(|d| key.spell(&key.diatonic(d, false))).collect(),
        sevenths: (0..7).map(|d| key.spell(&key.diatonic(d, true))).collect(),
        presets: presets(key),
    }
}

/// Lay a progression out one chord per bar from `start_bar` (0-based), `repeat` times.
pub fn lay_out(chords: &[String], beats_per_bar: u32, start_bar: u32, repeat: u32) -> Vec<ChordMark> {
    let bpb = beats_per_bar.max(1) as f64;
    (0..repeat.max(1))
        .flat_map(|r| chords.iter().enumerate().map(move |(i, c)| (r as usize * chords.len() + i, c)))
        .map(|(k, c)| ChordMark { beat: (start_bar as f64 + k as f64) * bpb, name: c.clone() })
        .collect()
}

/// Check a mix's chord track and key.
pub fn validate(chords: &[ChordMark], key: Option<&str>) -> Result<(), String> {
    if let Some(k) = key {
        Key::parse(k)?;
    }
    if chords.len() > MAX_CHORDS {
        return Err(format!("too many chords ({}, at most {MAX_CHORDS})", chords.len()));
    }
    let mut beats: Vec<f64> = vec![];
    for c in chords {
        if !(c.beat.is_finite() && c.beat >= 0.0 && c.beat <= MAX_BEAT) {
            return Err(format!("chord '{}': bad beat {}", c.name, c.beat));
        }
        parse(&c.name)?;
        if beats.iter().any(|b| (b - c.beat).abs() < 1e-6) {
            return Err(format!("two chords on beat {}", c.beat + 1.0));
        }
        beats.push(c.beat);
    }
    Ok(())
}

/// Each chord with the beats it covers, in order: (start, end, chord); "N.C." spans are left out.
/// The last chord ends at the bar line after it.
pub fn spans(chords: &[ChordMark], beats_per_bar: u32) -> Result<Vec<(f64, f64, Chord)>, String> {
    validate(chords, None)?;
    let bpb = beats_per_bar.max(1) as f64;
    let mut sorted: Vec<&ChordMark> = chords.iter().collect();
    sorted.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    let mut out = vec![];
    for (i, c) in sorted.iter().enumerate() {
        let end = match sorted.get(i + 1) {
            Some(n) => n.beat,
            None => ((c.beat / bpb + 1e-9).floor() + 1.0) * bpb,
        };
        if let Some(ch) = parse(&c.name)? {
            if end - c.beat > 1e-6 {
                out.push((c.beat, end, ch));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    /// The chord held, struck again at every bar line.
    Block,
    /// Chord tones upward in eighth notes, looping.
    Arpeggio,
    /// The bass note (slash bass, else root) on every beat.
    Bass,
}

/// Lowest MIDI key at or above `low` with pitch class `pc`.
fn at_or_above(pc: u8, low: u8) -> u8 {
    low + (pc + 12 - low % 12) % 12
}

/// Close-position voicing, root in F3..E4, slash bass (if any) under it within an octave.
fn voicing(c: &Chord) -> Vec<u8> {
    let r = at_or_above(c.root, 53);
    let mut v: Vec<u8> = c.quality.intervals().iter().map(|i| r + i).collect();
    if let Some(b) = c.bass {
        let below = at_or_above(b, r - 12);
        v.insert(0, if below >= r { below - 12 } else { below });
    }
    v
}

fn note(pitch: u8, start: f64, length: f64, velocity: u8) -> Note {
    let r = |x: f64| (x * 1e6).round() / 1e6;
    Note { pitch, start: r(start), length: r(length), velocity }
}

/// Split `[a, b)` at multiples of `step` (on the absolute beat grid).
fn cuts(a: f64, b: f64, step: f64) -> Vec<(f64, f64)> {
    let mut out = vec![];
    let mut s = a;
    while b - s > 1e-6 {
        let next = (((s / step) + 1e-9).floor() + 1.0) * step;
        let e = next.min(b);
        out.push((s, e));
        s = e;
    }
    out
}

/// A basic accompaniment for the chord track as one MIDI part. Every note's pitch class belongs
/// to the chord sounding at its start, and no note outlasts its chord.
pub fn accompany(chords: &[ChordMark], beats_per_bar: u32, pattern: Pattern) -> Result<MidiPart, String> {
    let bpb = beats_per_bar.max(1) as f64;
    let mut notes = vec![];
    for (a, b, c) in spans(chords, beats_per_bar)? {
        match pattern {
            Pattern::Block => {
                for (s, e) in cuts(a, b, bpb) {
                    let accent = (s / bpb).fract().abs() < 1e-6;
                    notes.extend(voicing(&c).into_iter().map(|p| note(p, s, e - s, if accent { 84 } else { 76 })));
                }
            }
            Pattern::Arpeggio => {
                let mut tones = voicing(&c);
                tones.push(at_or_above(c.root, 53) + 12);
                for (k, (s, e)) in cuts(a, b, 0.5).into_iter().enumerate() {
                    let on_beat = (s.fract()).abs() < 1e-6;
                    notes.push(note(tones[k % tones.len()], s, e - s, if on_beat { 82 } else { 70 }));
                }
            }
            Pattern::Bass => {
                let p = at_or_above(c.bass_pc(), 36);
                for (s, e) in cuts(a, b, 1.0) {
                    let downbeat = (s / bpb).fract().abs() < 1e-6;
                    notes.push(note(p, s, e - s, if downbeat { 96 } else { 86 }));
                }
            }
        }
    }
    if notes.is_empty() {
        return Err("the chord track has no chords to play".into());
    }
    notes.sort_by(|x, y| x.start.total_cmp(&y.start).then(x.pitch.cmp(&y.pitch)));
    let part = MidiPart { program: if pattern == Pattern::Bass { 33 } else { 0 }, drums: false, soundfont: None, notes };
    part.validate()?;
    Ok(part)
}

// ---- suggestion ------------------------------------------------------------------------------

/// Pitch-class energy per bar from chroma frames (`frames[t]` heard at `(t + 1) · hop` seconds,
/// see `musical::chroma_frames`), bar 1 starting at `tempo.offset`. Each bar sums to 1 (silent
/// bars are all zero).
pub fn bar_chroma_audio(frames: &[[f64; 12]], hop: f64, tempo: &Tempo, bars: usize) -> Vec<[f64; 12]> {
    let bar = 60.0 / tempo.bpm * tempo.beats_per_bar as f64;
    let mut out = vec![[0.0; 12]; bars];
    for (t, f) in frames.iter().enumerate() {
        let at = (t + 1) as f64 * hop - tempo.offset;
        if at < 0.0 {
            continue;
        }
        if let Some(o) = out.get_mut((at / bar) as usize) {
            o.iter_mut().zip(f).for_each(|(a, b)| *a += b);
        }
    }
    out.iter_mut().for_each(normalise);
    out
}

/// Pitch-class weight per bar from MIDI notes (beats × velocity), each bar summing to 1.
pub fn bar_chroma_notes(parts: &[&MidiPart], beats_per_bar: u32, bars: usize) -> Vec<[f64; 12]> {
    let bpb = beats_per_bar.max(1) as f64;
    let mut out = vec![[0.0; 12]; bars];
    for n in parts.iter().filter(|p| !p.drums).flat_map(|p| &p.notes) {
        for (s, e) in cuts(n.start, n.start + n.length, bpb) {
            if let Some(o) = out.get_mut((s / bpb + 1e-9) as usize) {
                o[(n.pitch % 12) as usize] += (e - s) * n.velocity as f64 / 127.0;
            }
        }
    }
    out.iter_mut().for_each(normalise);
    out
}

fn normalise(c: &mut [f64; 12]) {
    let s: f64 = c.iter().sum();
    if s > 1e-12 {
        c.iter_mut().for_each(|v| *v /= s);
    }
}

fn pearson(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    let (ma, mb) = (a.iter().sum::<f64>() / 12.0, b.iter().sum::<f64>() / 12.0);
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        num += (a[i] - ma) * (b[i] - mb);
        da += (a[i] - ma).powi(2);
        db += (b[i] - mb).powi(2);
    }
    if da <= 0.0 || db <= 0.0 { 0.0 } else { num / (da * db).sqrt() }
}

/// One suggested chord.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggested {
    pub beat: f64,
    pub name: String,
    /// Pearson r of the bar's pitch-class energy with the chord's tones (1 = only chord tones,
    /// evenly), rounded to 0.01; none for "N.C.".
    pub r: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub key: String,
    /// The key's correlation with the Krumhansl–Kessler profile (none when the mix sets its key).
    pub key_r: Option<f64>,
    pub chords: Vec<Suggested>,
    /// Bars that had sound.
    pub bars: usize,
    /// Mean r over the bars that had sound.
    pub mean_r: Option<f64>,
}

/// The diatonic triad of `key` that best matches each bar (ties: the earlier degree, so the
/// tonic wins). A chord is written only where it changes; a silent bar after sound gets "N.C.".
/// Also returns how many bars had sound and their mean r.
pub fn suggest(bars: &[[f64; 12]], key: &Key, beats_per_bar: u32) -> (Vec<Suggested>, usize, Option<f64>) {
    let bpb = beats_per_bar.max(1) as f64;
    let cands: Vec<(Chord, [f64; 12])> = (0..7)
        .map(|d| {
            let c = key.diatonic(d, false);
            let mut t = [0.0; 12];
            c.pitch_classes().into_iter().for_each(|p| t[p as usize] = 1.0);
            (c, t)
        })
        .collect();
    let mut out: Vec<Suggested> = vec![];
    let mut scores = vec![];
    for (i, b) in bars.iter().enumerate().take(MAX_BARS) {
        let silent = b.iter().all(|v| *v <= 0.0);
        let (name, r) = if silent {
            (NO_CHORD.to_string(), None)
        } else {
            let (c, score) = cands.iter().map(|(c, t)| (c, pearson(b, t))).fold((&cands[0].0, f64::NEG_INFINITY), |acc, x| if x.1 > acc.1 + 1e-9 { x } else { acc });
            scores.push(score);
            (key.spell(c), Some((score * 100.0).round() / 100.0))
        };
        match out.last() {
            Some(last) if last.name == name => {}
            None if silent => {}
            _ => out.push(Suggested { beat: i as f64 * bpb, name, r }),
        }
    }
    while out.last().is_some_and(|s| s.r.is_none()) {
        out.pop();
    }
    let n = scores.len();
    (out, n, (n > 0).then(|| (scores.iter().sum::<f64>() / n as f64 * 100.0).round() / 100.0))
}

/// Bars a mix of `seconds` covers from its first bar line.
pub fn bar_count(seconds: f64, tempo: &Tempo) -> usize {
    let bar = 60.0 / tempo.bpm * tempo.beats_per_bar as f64;
    (((seconds - tempo.offset) / bar).ceil().max(0.0) as usize).min(MAX_BARS)
}

/// Add two per-bar chroma sequences with equal weight (where both have sound), each bar summing to 1.
pub fn combine(a: &[[f64; 12]], b: &[[f64; 12]]) -> Vec<[f64; 12]> {
    (0..a.len().max(b.len()))
        .map(|i| {
            let mut c = [0.0; 12];
            for src in [a.get(i), b.get(i)].into_iter().flatten() {
                c.iter_mut().zip(src).for_each(|(x, y)| *x += y);
            }
            normalise(&mut c);
            c
        })
        .collect()
}

/// Chroma of all bars together, for key detection.
pub fn total(bars: &[[f64; 12]]) -> [f64; 12] {
    let mut c = [0.0; 12];
    bars.iter().for_each(|b| c.iter_mut().zip(b).for_each(|(x, y)| *x += y));
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcs(name: &str) -> Vec<u8> {
        let mut v = parse(name).unwrap().unwrap().pitch_classes();
        v.sort();
        v
    }

    #[test]
    fn chord_names_parse_to_their_tones() {
        assert_eq!(pcs("C"), [0, 4, 7]);
        assert_eq!(pcs("Cm"), [0, 3, 7]);
        assert_eq!(pcs("C7"), [0, 4, 7, 10]);
        assert_eq!(pcs("Cmaj7"), [0, 4, 7, 11]);
        assert_eq!(pcs("Cm7"), [0, 3, 7, 10]);
        assert_eq!(pcs("Cdim"), [0, 3, 6]);
        assert_eq!(pcs("Caug"), [0, 4, 8]);
        assert_eq!(pcs("Csus2"), [0, 2, 7]);
        assert_eq!(pcs("Csus4"), [0, 5, 7]);
        assert_eq!(pcs("Cdim7"), [0, 3, 6, 9]);
        assert_eq!(pcs("Bm7b5"), [2, 5, 9, 11]);
        assert_eq!(pcs("F#m"), [1, 6, 9]);
        assert_eq!(pcs("Bb"), [2, 5, 10]);
        assert_eq!(pcs("Ebmaj7"), [2, 3, 7, 10]);
        assert_eq!(pcs("Abm"), [3, 8, 11]);
        assert_eq!(pcs("E♭"), [3, 7, 10]);
        // spellings
        for (a, b) in [("CM7", "Cmaj7"), ("C-", "Cm"), ("Cmin7", "Cm7"), ("C°", "Cdim"), ("C+", "Caug"), ("Csus", "Csus4"), (" Am ", "Am"), ("Cø", "Cm7b5")] {
            assert_eq!(parse(a).unwrap(), parse(b).unwrap(), "{a} = {b}");
        }
        // slash bass: added to the tones when it is not one of them
        let ce = parse("C/E").unwrap().unwrap();
        assert_eq!((ce.bass, ce.bass_pc()), (Some(4), 4));
        assert_eq!(pcs("C/E"), [0, 4, 7]);
        assert_eq!(pcs("C/Bb"), [0, 4, 7, 10]);
        assert_eq!(parse("C/C").unwrap().unwrap().bass, None);
        assert_eq!(parse("N.C.").unwrap(), None);
        assert_eq!(parse("nc").unwrap(), None);
        for bad in ["", "H", "Cx", "C/", "C/X", "Cmaj9", "7", "C//E", "Am/Eb7"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn names_round_trip() {
        for q in ["", "m", "7", "maj7", "m7", "dim", "dim7", "m7b5", "aug", "sus2", "sus4"] {
            for root in FLAT {
                let n = format!("{root}{q}/E");
                let c = parse(&n).unwrap().unwrap();
                let back = c.name(true);
                assert_eq!(parse(&back).unwrap().unwrap(), c, "{n} -> {back}");
            }
        }
        assert_eq!(parse("Db/F").unwrap().unwrap().name(false), "C#/F");
    }

    #[test]
    fn keys_give_their_diatonic_chords() {
        let c = Key::parse("C Major").unwrap();
        let names: Vec<String> = (0..7).map(|d| c.spell(&c.diatonic(d, false))).collect();
        assert_eq!(names, ["C", "Dm", "Em", "F", "G", "Am", "Bdim"]);
        let sev: Vec<String> = (0..7).map(|d| c.spell(&c.diatonic(d, true))).collect();
        assert_eq!(sev, ["Cmaj7", "Dm7", "Em7", "Fmaj7", "G7", "Am7", "Bm7b5"]);
        let a = Key::parse("A minor").unwrap();
        let names: Vec<String> = (0..7).map(|d| a.spell(&a.diatonic(d, false))).collect();
        assert_eq!(names, ["Am", "Bdim", "C", "Dm", "Em", "F", "G"]);
        let eb = Key::parse("Eb Major").unwrap();
        assert!(eb.uses_flats());
        assert_eq!(eb.spell(&eb.diatonic(3, false)), "Ab");
        let fsm = Key::parse("F# minor").unwrap();
        assert!(!fsm.uses_flats());
        assert_eq!(fsm.spell(&fsm.diatonic(0, false)), "F#m");
        assert_eq!(Key::parse("Bbm").unwrap().name(), "Bb minor");
        assert_eq!(Key::parse("c# min").unwrap().name(), "C# minor");
        assert!(Key::parse("H Major").is_err() && Key::parse("C dorian").is_err());
    }

    #[test]
    fn presets_are_rendered_in_the_key() {
        let p = presets(&Key::parse("C Major").unwrap());
        assert_eq!(p.iter().map(|x| x.id).collect::<Vec<_>>(), PRESET_IDS);
        assert_eq!(p[0].chords, ["C", "G", "Am", "F"]);
        assert_eq!(p[1].chords, ["Am", "F", "C", "G"]);
        assert_eq!(p[2].chords, ["Dm7", "G7", "Cmaj7", "Cmaj7"]);
        assert_eq!(p[3].chords, ["C", "Am", "F", "G"]);
        assert_eq!(p[4].chords, ["C7", "F7", "C7", "C7", "F7", "F7", "C7", "C7", "G7", "F7", "C7", "G7"]);
        let info = key_info(&Key::parse("D Major").unwrap());
        assert_eq!(info.scale, [2, 4, 6, 7, 9, 11, 1]);
        assert_eq!(info.triads, ["D", "Em", "F#m", "G", "A", "Bm", "C#dim"]);
        assert_eq!(info.sevenths[4], "A7");
        let g = presets(&Key::parse("G Major").unwrap());
        assert_eq!(g[0].chords, ["G", "D", "Em", "C"]);
        let am = presets(&Key::parse("A minor").unwrap());
        assert_eq!(am[0].chords, ["Am", "Em", "F", "Dm"]);
        assert_eq!(am[4].chords[..3], ["Am7", "Dm7", "Am7"]);
        assert_eq!(am[4].chords[8], "E7");
        // every preset chord parses
        for k in ["C Major", "Eb Major", "F# minor", "Bb minor"] {
            for p in presets(&Key::parse(k).unwrap()) {
                for c in &p.chords {
                    assert!(parse(c).unwrap().is_some(), "{k} {}: {c}", p.id);
                }
            }
        }
    }

    #[test]
    fn progressions_lay_out_one_chord_per_bar() {
        let c: Vec<String> = ["C", "G", "Am", "F"].map(String::from).to_vec();
        let m = lay_out(&c, 3, 1, 2);
        assert_eq!(m.len(), 8);
        assert_eq!((m[0].beat, m[0].name.as_str()), (3.0, "C"));
        assert_eq!((m[7].beat, m[7].name.as_str()), (24.0, "F"));
    }

    #[test]
    fn the_chord_track_is_checked() {
        let ok = vec![ChordMark { beat: 0.0, name: "C".into() }, ChordMark { beat: 4.0, name: "N.C.".into() }];
        assert!(validate(&ok, Some("A minor")).is_ok());
        assert!(validate(&ok, Some("A dorian")).is_err());
        assert!(validate(&[ChordMark { beat: 0.0, name: "Q".into() }], None).is_err());
        assert!(validate(&[ChordMark { beat: -1.0, name: "C".into() }], None).is_err());
        assert!(validate(&[ChordMark { beat: f64::NAN, name: "C".into() }], None).is_err());
        assert!(validate(&[ChordMark { beat: 2.0, name: "C".into() }, ChordMark { beat: 2.0, name: "G".into() }], None).is_err());
    }

    #[test]
    fn spans_run_to_the_next_chord_and_the_last_to_its_bar_line() {
        let marks = vec![
            ChordMark { beat: 4.0, name: "G".into() },
            ChordMark { beat: 0.0, name: "C".into() },
            ChordMark { beat: 6.0, name: "N.C.".into() },
            ChordMark { beat: 9.0, name: "F".into() },
        ];
        let s = spans(&marks, 4).unwrap();
        let got: Vec<(f64, f64, String)> = s.iter().map(|(a, b, c)| (*a, *b, c.name(false))).collect();
        assert_eq!(got, [(0.0, 4.0, "C".into()), (4.0, 6.0, "G".into()), (9.0, 12.0, "F".into())]);
        // a last chord on a bar line lasts the whole bar
        let s = spans(&[ChordMark { beat: 8.0, name: "Am".into() }], 4).unwrap();
        assert_eq!((s[0].0, s[0].1), (8.0, 12.0));
    }

    /// The acceptance check of H2: every generated note belongs to the chord sounding at its
    /// start and ends within that chord.
    fn assert_notes_belong(marks: &[ChordMark], bpb: u32, part: &MidiPart) {
        let s = spans(marks, bpb).unwrap();
        for n in &part.notes {
            let (a, b, c) = s.iter().find(|(a, b, _)| n.start >= *a - 1e-9 && n.start < *b - 1e-9).unwrap_or_else(|| panic!("note {n:?} is outside every chord"));
            assert!(c.pitch_classes().contains(&(n.pitch % 12)), "{n:?} not in {}", c.name(false));
            assert!(n.start + n.length <= b + 1e-6, "{n:?} outlasts its chord ({a}..{b})");
        }
    }

    #[test]
    fn every_generated_note_belongs_to_its_chord() {
        let all = ["C", "Cm", "C7", "Cmaj7", "Cm7", "Cdim", "Caug", "Csus2", "Csus4", "Cdim7", "Cm7b5", "C/E", "Am/G", "F#m7/E", "Bb/D"];
        for bpb in [3u32, 4, 5] {
            let marks: Vec<ChordMark> = all.iter().enumerate().map(|(i, n)| ChordMark { beat: i as f64 * bpb as f64, name: n.to_string() }).collect();
            for pat in [Pattern::Block, Pattern::Arpeggio, Pattern::Bass] {
                let p = accompany(&marks, bpb, pat).unwrap();
                assert!(!p.notes.is_empty());
                assert_notes_belong(&marks, bpb, &p);
            }
        }
        // the four-chord progression from the acceptance test, uneven spans included
        let key = Key::parse("D Major").unwrap();
        let mut marks = lay_out(&presets(&key)[0].chords, 4, 0, 2);
        marks.push(ChordMark { beat: 2.5, name: "A/C#".into() });
        marks.push(ChordMark { beat: 30.0, name: "N.C.".into() });
        for pat in [Pattern::Block, Pattern::Arpeggio, Pattern::Bass] {
            assert_notes_belong(&marks, 4, &accompany(&marks, 4, pat).unwrap());
        }
    }

    /// H2 acceptance, end to end in Rust: a four-chord preset, all three patterns, exported as
    /// one .mid with chord markers and read back.
    #[test]
    fn a_four_chord_progression_exports_with_markers_and_in_chord_notes() {
        let tempo = Tempo { bpm: 100.0, beats_per_bar: 4, offset: 0.0 };
        let key = Key::parse("G Major").unwrap();
        let marks = lay_out(&presets(&key)[0].chords, 4, 0, 2);
        assert_eq!(marks.iter().take(4).map(|m| m.name.as_str()).collect::<Vec<_>>(), ["G", "D", "Em", "C"]);
        let parts: Vec<(String, MidiPart)> = [Pattern::Block, Pattern::Arpeggio, Pattern::Bass].iter().map(|&p| (format!("{p:?}"), accompany(&marks, 4, p).unwrap())).collect();
        let bytes = super::super::midi::export_tracks(&parts, &tempo, &marks).unwrap();
        let back = super::super::midi::import(&bytes).unwrap();
        assert_eq!(back.chords, marks);
        assert_eq!(back.parts.len(), 3);
        for (_, p) in &back.parts {
            assert_notes_belong(&back.chords, 4, p);
        }
        for (_, p) in &parts {
            let one = super::super::midi::import(&super::super::midi::export(p, &tempo, &marks).unwrap()).unwrap();
            assert_eq!(one.chords, marks);
        }
    }

    #[test]
    fn patterns_have_their_shape() {
        let marks = lay_out(&["C".into(), "G/B".into()], 4, 0, 1);
        let block = accompany(&marks, 4, Pattern::Block).unwrap();
        assert_eq!(block.notes.len(), 3 + 4, "C triad, then G/B: B under G-B-D");
        assert!(block.notes.iter().all(|n| n.length == 4.0));
        let gb: Vec<u8> = block.notes.iter().filter(|n| n.start == 4.0).map(|n| n.pitch).collect();
        assert_eq!(gb[0] % 12, 11, "slash bass lowest");
        assert!(gb[0] < gb[1]);
        let arp = accompany(&marks, 4, Pattern::Arpeggio).unwrap();
        assert_eq!(arp.notes.len(), 16, "eighth notes over 8 beats");
        assert!(arp.notes.iter().all(|n| n.length == 0.5));
        assert_eq!(arp.notes[..4].iter().map(|n| n.pitch).collect::<Vec<_>>(), [60, 64, 67, 72]);
        let bass = accompany(&marks, 4, Pattern::Bass).unwrap();
        assert_eq!(bass.program, 33);
        assert_eq!(bass.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), [36, 36, 36, 36, 47, 47, 47, 47]);
        assert!(bass.notes.iter().all(|n| (36..=47).contains(&n.pitch)));
        assert!(accompany(&[ChordMark { beat: 0.0, name: "N.C.".into() }], 4, Pattern::Block).is_err());
        assert!(accompany(&[], 4, Pattern::Block).is_err());
    }

    fn tone(pcs: &[u8]) -> [f64; 12] {
        let mut c = [0.0; 12];
        pcs.iter().for_each(|p| c[*p as usize] = 1.0);
        normalise(&mut c);
        c
    }

    #[test]
    fn suggestion_picks_the_matching_diatonic_chord_per_bar() {
        let key = Key::parse("C Major").unwrap();
        // C, G, Am, F, (silence), F — with a passing tone in the G bar
        let mut g = tone(&[7, 11, 2]);
        g[5] += 0.1;
        let bars = vec![tone(&[0, 4, 7]), g, tone(&[9, 0, 4]), tone(&[5, 9, 0]), [0.0; 12], tone(&[5, 9, 0]), [0.0; 12]];
        let (s, n, m) = suggest(&bars, &key, 4);
        let got: Vec<(f64, &str)> = s.iter().map(|x| (x.beat, x.name.as_str())).collect();
        assert_eq!(got, [(0.0, "C"), (4.0, "G"), (8.0, "Am"), (12.0, "F"), (16.0, "N.C."), (20.0, "F")]);
        assert_eq!(s[0].r, Some(1.0));
        assert!(s[1].r.unwrap() < 1.0 && s[1].r.unwrap() > 0.8);
        // repeated bars are one chord
        assert_eq!(n, 5);
        assert!(m.unwrap() > 0.9);
        let (s, ..) = suggest(&[tone(&[0, 4, 7]), tone(&[0, 4, 7]), tone(&[7, 11, 2])], &key, 3);
        assert_eq!(s.iter().map(|x| x.beat).collect::<Vec<_>>(), [0.0, 6.0]);
        // leading silence writes nothing; out-of-key chroma still maps to a diatonic chord
        let (s, ..) = suggest(&[[0.0; 12], tone(&[2, 6, 9])], &key, 4);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].beat, 4.0);
        assert!((0..7).any(|d| key.spell(&key.diatonic(d, false)) == s[0].name));
    }

    /// Sine triads, one per bar, through the real chroma frames: the suggestion finds them and
    /// the key.
    #[test]
    fn suggestion_reads_chords_from_audio() {
        use super::super::post::{audio::Audio, musical};
        let tempo = Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.25 };
        let sr = 48_000u32;
        let bars: [&[u8]; 6] = [&[60, 64, 67], &[55, 59, 62], &[57, 60, 64], &[53, 57, 60], &[55, 59, 62], &[60, 64, 67]];
        let bar_len = (2.0 * sr as f64) as usize;
        let lead = (0.25 * sr as f64) as usize;
        let mut frames = vec![[0.0f32; 2]; lead + bar_len * bars.len()];
        for (b, keys) in bars.iter().enumerate() {
            for k in 0..bar_len {
                let t = k as f64 / sr as f64;
                let v: f64 = keys.iter().map(|&p| (2.0 * std::f64::consts::PI * 440.0 * 2f64.powf((p as f64 - 69.0) / 12.0) * t).sin()).sum::<f64>() * 0.2;
                frames[lead + b * bar_len + k] = [v as f32; 2];
            }
        }
        let a = Audio { sr, frames };
        let (cf, hop) = musical::chroma_frames(&a);
        let per_bar = bar_chroma_audio(&cf, hop, &tempo, bar_count(a.seconds(), &tempo));
        assert_eq!(per_bar.len(), 6);
        let guess = musical::key_guesses(&total(&per_bar));
        assert_eq!(guess[0].key, "C Major");
        let (s, n, mean) = suggest(&per_bar, &Key::parse(&guess[0].key).unwrap(), 4);
        assert_eq!(s.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["C", "G", "Am", "F", "G", "C"]);
        assert_eq!(n, 6);
        assert!(mean.unwrap() > 0.7, "{mean:?}");
    }

    #[test]
    fn bar_chroma_comes_from_frames_and_notes() {
        let tempo = Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.5 };
        // bars are 2 s; hop 0.1 s: frame t heard at (t + 1)/10 s
        let frames: Vec<[f64; 12]> = (0..44).map(|t| if (t + 1) as f64 * 0.1 < 2.5 { tone(&[0, 4, 7]) } else { tone(&[7, 11, 2]) }).collect();
        let b = bar_chroma_audio(&frames, 0.1, &tempo, 3);
        assert!((b[0].iter().sum::<f64>() - 1.0).abs() < 1e-9);
        assert!(b[0][0] > 0.3 && b[0][11] == 0.0, "frames before the offset are left out");
        assert!(b[1][11] > 0.3 && b[1][0] == 0.0);
        assert_eq!(b[2], [0.0; 12]);
        assert_eq!(bar_count(6.0, &tempo), 3);
        let p = MidiPart { program: 0, drums: false, soundfont: None, notes: vec![Note { pitch: 60, start: 2.0, length: 4.0, velocity: 127 }, Note { pitch: 67, start: 4.0, length: 1.0, velocity: 127 }] };
        let mut d = p.clone();
        d.drums = true;
        let nb = bar_chroma_notes(&[&p, &d], 4, 2);
        assert_eq!(nb[0][0], 1.0);
        let both = combine(&b, &nb);
        assert_eq!(both.len(), 3);
        assert!((both[1].iter().sum::<f64>() - 1.0).abs() < 1e-9 && both[1][0] > 0.0 && both[1][11] > 0.0);
        assert!(total(&both)[0] > 0.0);
        assert!((nb[1][0] - 2.0 / 3.0).abs() < 1e-9 && (nb[1][7] - 1.0 / 3.0).abs() < 1e-9);
    }
}
