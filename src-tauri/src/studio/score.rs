//! Staff view, step input and MusicXML export of a MIDI track (milestone G5).
//!
//! The staff is a read-only picture of the notes: Rust works out the spelling (clefs, key
//! signature, accidentals, note values, ties and rests) so the React side only draws it, and the
//! same layout is written out as MusicXML for printing in a notation program. Step input adds
//! notes at a cursor the way notation programs do (letter keys, duration keys); each step returns
//! a new part, which the mixer stores as an ordinary undoable change.
//!
//! Rhythm spelling is deliberately simple: times are rounded per beat to sixteenths or to eighth
//! triplets (whichever fits the notes in that beat better), the staff shows what sounds at each
//! moment as one voice (overlapping notes are split and tied), and note values are chosen
//! greedily from the beat grid with ties across beats and barlines. It is a view, not engraving.

use super::chords::Key;
use super::midi::{MAX_BEAT, MidiPart, Note};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Layout ticks per quarter-note beat: 4 sixteenths and 3 triplet eighths both fit.
pub const TICKS: i64 = 12;
/// Notes from this key up go on the treble staff of a grand staff (middle C).
const SPLIT: u8 = 60;
const NAT: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
const LETTERS: [char; 7] = ['C', 'D', 'E', 'F', 'G', 'A', 'B'];
/// Diatonic number (octave * 7 + letter) of each clef's bottom line: E4 and G2.
const TREBLE_BOTTOM: i32 = 4 * 7 + 2;
const BASS_BOTTOM: i32 = 2 * 7 + 4;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Head {
    pub pitch: u8,
    /// Letter 0..6 (C..B), alteration in semitones and octave of the spelled note.
    pub letter: u8,
    pub alter: i8,
    pub octave: i32,
    /// Staff position: 0 = bottom line, 1 = the space above, 8 = top line; below 0 and above 8
    /// need ledger lines.
    pub pos: i32,
    /// Accidental to print (−2..2, 0 = natural); none when the key signature or an earlier
    /// accidental in the bar already gives this note.
    pub acc: Option<i8>,
    /// Tied to the same key in the next event.
    pub tie: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    /// Beats from the first bar.
    pub start: f64,
    pub length: f64,
    pub rest: bool,
    /// 1 = whole, 2 = half, 4 = quarter, 8 = eighth, 16 = sixteenth.
    pub value: u8,
    pub dots: u8,
    /// Part of an eighth-note triplet group (3 in the time of 2).
    pub triplet: bool,
    /// A rest filling the whole bar.
    pub whole_bar: bool,
    /// Lowest first.
    pub heads: Vec<Head>,
    pub stem_up: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Staff {
    /// "treble" or "bass".
    pub clef: &'static str,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StaffLayout {
    /// Key signature: sharps (> 0) or flats (< 0).
    pub fifths: i32,
    pub key: Option<String>,
    /// Whether the key was detected from the notes (no key set on the mix).
    pub detected: bool,
    pub beats_per_bar: u32,
    pub bars: usize,
    /// Drum parts are not drawn on a staff.
    pub drums: bool,
    pub staves: Vec<Staff>,
}

/// Sharps (> 0) or flats (< 0) of a key's signature.
pub fn key_fifths(key: &Key) -> i32 {
    let major = if key.minor { (key.tonic + 3) % 12 } else { key.tonic };
    let s = (major as i32 * 7).rem_euclid(12);
    match s {
        0 => 0,
        // F# major / D# minor (6 sharps) or Gb major / Eb minor (6 flats): follow the key's name
        6 => if key.name().contains('#') { 6 } else { -6 },
        _ if key.uses_flats() => s - 12,
        _ => s,
    }
}

/// The alteration the key signature gives each letter.
fn key_alters(fifths: i32) -> [i32; 7] {
    const SHARPS: [usize; 7] = [3, 0, 4, 1, 5, 2, 6];
    const FLATS: [usize; 7] = [6, 2, 5, 1, 4, 0, 3];
    let mut a = [0; 7];
    for &l in SHARPS.iter().take(fifths.clamp(0, 7) as usize) {
        a[l] = 1;
    }
    for &l in FLATS.iter().take((-fifths).clamp(0, 7) as usize) {
        a[l] = -1;
    }
    a
}

/// Spell a key in a key: scale notes with the signature's letters; others with the smaller
/// accidental (a natural first), else by their degree in the key (in C major: C#, Eb, F#, Ab,
/// Bb; in A minor: Bb, C#, D#, F#, G#). Without a key, as in C major. Returns (letter, alter, octave).
pub fn spell(pitch: u8, key: Option<&Key>) -> (u8, i8, i32) {
    let fifths = key.map_or(0, key_fifths);
    let ka = key_alters(fifths);
    let pc = pitch as i32 % 12;
    let find = |d: i32| (0..7).find(|&l| (NAT[l] + ka[l] + d).rem_euclid(12) == pc).map(|l| (l, ka[l] + d));
    let (letter, alter) = find(0).unwrap_or_else(|| {
        let (up, down) = (find(1).expect("a scale note below"), find(-1).expect("a scale note above"));
        // a natural beats an accidental (F natural in G major, not E#)
        if up.1.abs() != down.1.abs() {
            return if up.1.abs() < down.1.abs() { up } else { down };
        }
        // by scale degree: major keys raise the 1st and 4th (C#, F# in C) and lower the 3rd, 6th
        // and 7th (Eb, Ab, Bb); minor keys raise the 3rd, 4th, 6th and 7th (melodic and
        // harmonic minor, Picardy third) and lower the 2nd
        let (tonic, minor) = key.map_or((0, false), |k| (k.tonic as i32, k.minor));
        let r = (pc - tonic).rem_euclid(12);
        let raise = if minor { matches!(r, 4 | 6 | 9 | 11) } else { matches!(r, 1 | 6) };
        if raise { up } else { down }
    });
    let octave = (pitch as i32 - alter - NAT[letter]).div_euclid(12) - 1;
    (letter as u8, alter as i8, octave)
}

/// The key named on the mix, else the best match for the notes' pitch classes (each weighted by
/// its length), as key detection reports it.
pub fn key_for(part: &MidiPart, mix_key: Option<&str>) -> (Option<Key>, bool) {
    if let Some(k) = mix_key.and_then(|k| Key::parse(k).ok()) {
        return (Some(k), false);
    }
    let mut c = [0.0f64; 12];
    for n in &part.notes {
        c[n.pitch as usize % 12] += n.length;
    }
    let guess = super::post::musical::key_guesses(&c).into_iter().next().and_then(|g| Key::parse(&g.key).ok());
    (guess, guess.is_some())
}

/// Tick of a beat position, rounded to the beat's grid (3 or 4 steps).
fn quantise(x: f64, triplet: &HashSet<i64>) -> i64 {
    let b = (x + 1e-9).floor() as i64;
    let div = if triplet.contains(&b) { 3 } else { 4 };
    let k = ((x - b as f64) * div as f64).round() as i64;
    b * TICKS + k * TICKS / div
}

/// Beats whose note starts and ends fit eighth triplets better than sixteenths.
fn triplet_beats(notes: &[Note]) -> HashSet<i64> {
    let mut err: HashMap<i64, (f64, f64)> = HashMap::new();
    for x in notes.iter().flat_map(|n| [n.start, n.start + n.length]) {
        let b = (x + 1e-9).floor();
        let f = x - b;
        if f < 1e-6 {
            continue;
        }
        let e = err.entry(b as i64).or_default();
        e.0 += (f - (f * 4.0).round() / 4.0).abs();
        e.1 += (f - (f * 3.0).round() / 3.0).abs();
    }
    err.into_iter().filter(|(_, (four, three))| *three + 1e-6 < *four).map(|(b, _)| b).collect()
}

/// Note values that fill `len` ticks from `pos` ticks into a bar: (ticks, value, dots, triplet).
fn pieces(mut pos: i64, mut len: i64, triplet: bool) -> Vec<(i64, u8, u8, bool)> {
    // (ticks, value, dots, start must be a multiple of); a value shorter than a beat may also
    // start anywhere if it ends on the beat (sixteenth + dotted eighth)
    const PLAIN: [(i64, u8, u8, i64); 9] = [(72, 1, 1, 72), (48, 1, 0, 48), (36, 2, 1, 48), (24, 2, 0, 24), (18, 4, 1, 24), (12, 4, 0, 12), (9, 8, 1, 12), (6, 8, 0, 6), (3, 16, 0, 3)];
    const TRIPLET: [(i64, u8, u8, i64); 3] = [(12, 4, 0, 12), (8, 4, 0, 4), (4, 8, 0, 4)];
    let mut out = vec![];
    while len > 0 {
        let table: &[(i64, u8, u8, i64)] = if triplet { &TRIPLET } else { &PLAIN };
        let (t, v, d, _) = table.iter().copied().find(|&(t, _, _, a)| t <= len && (pos % a == 0 || (t < TICKS && (pos + t) % TICKS == 0))).unwrap_or(table[table.len() - 1]);
        let t = t.min(len);
        out.push((t, v, d, triplet && t != 12));
        pos += t;
        len -= t;
    }
    out
}

/// Lay a part out on a treble, bass or grand staff.
pub fn layout(part: &MidiPart, beats_per_bar: u32, mix_key: Option<&str>) -> StaffLayout {
    let (key, detected) = key_for(part, mix_key);
    let fifths = key.as_ref().map_or(0, key_fifths);
    let bpb = beats_per_bar.max(1);
    let bar_ticks = bpb as i64 * TICKS;
    let mut out = StaffLayout { fifths, key: key.map(|k| k.name()), detected, beats_per_bar: bpb, bars: 0, drums: part.drums, staves: vec![] };
    if part.drums {
        return out;
    }
    let trip = triplet_beats(&part.notes);
    // (start tick, end tick, pitch)
    let notes: Vec<(i64, i64, u8)> = part
        .notes
        .iter()
        .map(|n| {
            let s = quantise(n.start, &trip);
            let e = quantise(n.start + n.length, &trip);
            let min = if trip.contains(&(s / TICKS)) { 4 } else { 3 };
            (s, e.max(s + min), n.pitch)
        })
        .collect();
    let lo = notes.iter().map(|n| n.2).min().unwrap_or(SPLIT);
    let hi = notes.iter().map(|n| n.2).max().unwrap_or(SPLIT);
    let clefs: Vec<(&'static str, Box<dyn Fn(u8) -> bool>)> = if lo >= 55 || notes.is_empty() {
        vec![("treble", Box::new(|_| true))]
    } else if hi <= 64 {
        vec![("bass", Box::new(|_| true))]
    } else {
        vec![("treble", Box::new(|p| p >= SPLIT)), ("bass", Box::new(|p| p < SPLIT))]
    };
    let end = notes.iter().map(|n| n.1).max().unwrap_or(0);
    out.bars = ((end + bar_ticks - 1) / bar_ticks).max(0) as usize;
    let total = out.bars as i64 * bar_ticks;
    for (clef, on) in clefs {
        let mine: Vec<&(i64, i64, u8)> = notes.iter().filter(|n| on(n.2)).collect();
        // triplet beats of this staff: those where its own notes start or end inside the beat
        // (a note held through another staff's triplets stays in plain note values)
        let trip: HashSet<i64> = mine.iter().flat_map(|n| [n.0, n.1]).filter(|x| x % TICKS != 0 && trip.contains(&(x / TICKS))).map(|x| x / TICKS).collect();
        let mut cuts: BTreeSet<i64> = (0..=out.bars as i64).map(|b| b * bar_ticks).collect();
        for n in &mine {
            cuts.insert(n.0);
            cuts.insert(n.1);
        }
        for &b in &trip {
            cuts.insert(b * TICKS);
            // two triplet beats from an even beat of the bar make one group: triplet quarters
            // may cross the middle
            let paired = |b: i64| (b % bpb as i64) % 2 == 0 && trip.contains(&b) && trip.contains(&(b + 1));
            if !paired(b) {
                cuts.insert((b + 1) * TICKS);
            }
            if b > 0 && paired(b - 1) {
                cuts.remove(&(b * TICKS));
            }
        }
        let cuts: Vec<i64> = cuts.into_iter().filter(|&c| c <= total).collect();
        let bottom = if clef == "treble" { TREBLE_BOTTOM } else { BASS_BOTTOM };
        let mut events = vec![];
        let mut bar_acc: HashMap<i32, i8> = HashMap::new();
        let mut bar_of = -1;
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let bar = a / bar_ticks;
            if bar != bar_of {
                bar_of = bar;
                bar_acc.clear();
            }
            let mut sounding: Vec<&(i64, i64, u8)> = mine.iter().copied().filter(|n| n.0 <= a && n.1 > a).collect();
            sounding.sort_by_key(|n| n.2);
            sounding.dedup_by_key(|n| n.2);
            let in_bar = a - bar * bar_ticks;
            if sounding.is_empty() && in_bar == 0 && b - a == bar_ticks {
                events.push(Event { start: a as f64 / TICKS as f64, length: (b - a) as f64 / TICKS as f64, rest: true, value: 1, dots: 0, triplet: false, whole_bar: true, heads: vec![], stem_up: true });
                continue;
            }
            let mut at = a;
            for (t, value, dots, triplet) in pieces(in_bar, b - a, trip.contains(&(a / TICKS))) {
                let heads: Vec<Head> = sounding
                    .iter()
                    .map(|n| {
                        let (letter, alter, octave) = spell(n.2, key.as_ref());
                        let d = octave * 7 + letter as i32;
                        let held = n.0 < at;
                        let want = bar_acc.get(&d).copied().unwrap_or(key_alters(fifths)[letter as usize] as i8);
                        let acc = (!held && want != alter).then_some(alter);
                        bar_acc.insert(d, alter);
                        Head { pitch: n.2, letter, alter, octave, pos: d - bottom, acc, tie: n.1 > at + t }
                    })
                    .collect();
                let mean = if heads.is_empty() { 4.0 } else { heads.iter().map(|h| h.pos as f64).sum::<f64>() / heads.len() as f64 };
                events.push(Event { start: at as f64 / TICKS as f64, length: t as f64 / TICKS as f64, rest: heads.is_empty(), value, dots, triplet, whole_bar: false, heads, stem_up: mean < 4.0 });
                at += t;
            }
        }
        out.staves.push(Staff { clef, events });
    }
    out
}

// ---- step input --------------------------------------------------------------------------------

/// One key press of step input.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepKey {
    /// A letter A–G: the key-signature note nearest the previous one (with `chord`, the nearest
    /// one above the previous note, added to it without moving the cursor).
    Letter { letter: char, chord: bool },
    /// An exact key (on-screen keyboard or a MIDI keyboard).
    Pitch { pitch: u8, chord: bool },
    /// A rest: the cursor moves on by the duration.
    Rest,
    /// Delete the previous note or chord (or step back over a rest).
    Back,
    /// Move the last entered note by semitones (±1 sharp/flat, ±12 octave).
    Shift { semitones: i32 },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StepState {
    /// Beats from the first bar.
    pub cursor: f64,
    /// The last entered note, which chords build on and Shift moves.
    #[serde(default)]
    pub last: Option<Note>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepOut {
    pub part: MidiPart,
    pub state: StepState,
}

const EPS: f64 = 1e-6;

/// The key of `pc` nearest to `near` (upward on a tie), or with `above` the nearest above it.
fn nearest(pc: i32, near: i32, above: bool) -> i32 {
    let base = near - near.rem_euclid(12) + pc;
    let options = [base - 12, base, base + 12, base + 24];
    let pick = if above { options.iter().copied().filter(|&p| p > near).min() } else { options.iter().copied().min_by_key(|&p| ((p - near).abs(), -p)) };
    pick.unwrap_or(base)
}

fn round_beat(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// Apply one step-input key at the cursor with the given duration (beats).
pub fn step(part: &MidiPart, st: &StepState, key: &StepKey, length: f64, mix_key: Option<&str>, velocity: u8) -> Result<StepOut, String> {
    if !(length.is_finite() && length > 0.0 && length <= 16.0) {
        return Err(format!("bad step length {length}"));
    }
    let mut part = part.clone();
    let mut st = st.clone();
    st.cursor = round_beat(st.cursor.clamp(0.0, MAX_BEAT));
    let add = |part: &mut MidiPart, n: Note| {
        // a key cannot sound twice: drop or shorten the same key where the new note goes
        let (s, e) = (n.start, n.start + n.length);
        part.notes.retain(|x| x.pitch != n.pitch || x.start + x.length <= s + EPS || x.start >= e - EPS || x.start < s - EPS);
        for x in part.notes.iter_mut().filter(|x| x.pitch == n.pitch && x.start < s - EPS && x.start + x.length > s + EPS) {
            x.length = round_beat(s - x.start);
        }
        part.notes.push(n);
    };
    let reference = |part: &MidiPart, st: &StepState| -> i32 {
        st.last.as_ref().map(|n| n.pitch as i32).or_else(|| part.notes.iter().filter(|n| n.start < st.cursor - EPS).max_by(|a, b| a.start.total_cmp(&b.start)).map(|n| n.pitch as i32)).unwrap_or(67)
    };
    match *key {
        StepKey::Letter { chord, .. } | StepKey::Pitch { chord, .. } => {
            let chord = chord && st.last.is_some();
            let near = reference(&part, &st);
            let pitch = match *key {
                StepKey::Letter { letter, .. } => {
                    let l = LETTERS.iter().position(|c| *c == letter.to_ascii_uppercase()).ok_or_else(|| format!("'{letter}' is not a note letter"))?;
                    let fifths = mix_key.and_then(|k| Key::parse(k).ok()).as_ref().map_or(0, key_fifths);
                    nearest((NAT[l] + key_alters(fifths)[l]).rem_euclid(12), near, chord)
                }
                StepKey::Pitch { pitch, .. } => pitch as i32,
                _ => unreachable!(),
            };
            if !(0..=127).contains(&pitch) {
                return Err("the note is outside the keyboard".into());
            }
            let (start, length) = match (&st.last, chord) {
                (Some(l), true) => (l.start, l.length),
                _ => (st.cursor, round_beat(length)),
            };
            if start > MAX_BEAT {
                return Err("the cursor is past the end of the timeline".into());
            }
            let n = Note { pitch: pitch as u8, start, length, velocity: velocity.clamp(1, 127) };
            add(&mut part, n.clone());
            if !chord {
                st.cursor = round_beat(start + length);
            }
            st.last = Some(n);
        }
        StepKey::Rest => {
            st.cursor = round_beat((st.cursor + length).min(MAX_BEAT));
            st.last = None;
        }
        StepKey::Back => {
            let prev = part.notes.iter().filter(|n| n.start < st.cursor - EPS).map(|n| n.start).fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.max(s))));
            match prev {
                Some(p) => {
                    let end = part.notes.iter().filter(|n| (n.start - p).abs() < EPS).map(|n| n.start + n.length).fold(p, f64::max);
                    if end < st.cursor - EPS {
                        // a rest before the cursor: step back over it first
                        st.cursor = round_beat(end.max(st.cursor - length));
                    } else {
                        part.notes.retain(|n| (n.start - p).abs() >= EPS);
                        st.cursor = p;
                    }
                }
                None => st.cursor = round_beat((st.cursor - length).max(0.0)),
            }
            st.last = None;
        }
        StepKey::Shift { semitones } => {
            let Some(last) = st.last.clone() else { return Err("enter a note first".into()) };
            let to = last.pitch as i32 + semitones;
            if !(0..=127).contains(&to) {
                return Err("the note is outside the keyboard".into());
            }
            let i = part.notes.iter().position(|n| *n == last).ok_or("the last entered note is no longer there")?;
            part.notes.remove(i);
            let moved = Note { pitch: to as u8, ..last };
            add(&mut part, moved.clone());
            st.last = Some(moved);
        }
    }
    part.notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    part.validate()?;
    Ok(StepOut { part, state: st })
}

// ---- MusicXML export -------------------------------------------------------------------------

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn type_name(value: u8) -> &'static str {
    match value {
        1 => "whole",
        2 => "half",
        4 => "quarter",
        8 => "eighth",
        _ => "16th",
    }
}

/// Write a part as a one-part MusicXML score (`score-partwise` 4.0) from its staff layout, for
/// printing in a notation program. Times are the layout's (rounded to sixteenths or eighth
/// triplets per beat).
pub fn export_musicxml(name: &str, part: &MidiPart, bpm: f64, beats_per_bar: u32, mix_key: Option<&str>) -> Result<String, String> {
    part.validate()?;
    if part.drums {
        return Err("drum tracks are not written as MusicXML; export them as .mid".into());
    }
    if part.notes.is_empty() {
        return Err("the track has no notes".into());
    }
    let lay = layout(part, beats_per_bar, mix_key);
    let bar_beats = lay.beats_per_bar as f64;
    let staves = lay.staves.len();
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\"?>\n");
    x.push_str("<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">\n");
    x.push_str("<score-partwise version=\"4.0\">\n");
    x.push_str(&format!("  <work><work-title>{}</work-title></work>\n", esc(name)));
    x.push_str("  <identification><encoding><software>Nusic Studio</software></encoding></identification>\n");
    x.push_str(&format!(
        "  <part-list><score-part id=\"P1\"><part-name>{}</part-name><score-instrument id=\"P1-I1\"><instrument-name>{}</instrument-name></score-instrument><midi-instrument id=\"P1-I1\"><midi-channel>1</midi-channel><midi-program>{}</midi-program></midi-instrument></score-part></part-list>\n",
        esc(name),
        esc(name),
        part.program as u32 + 1
    ));
    x.push_str("  <part id=\"P1\">\n");
    let ticks = |beats: f64| (beats * TICKS as f64).round() as i64;
    // per staff: keys tied from the previous event
    let mut tied_in: Vec<HashSet<u8>> = vec![HashSet::new(); staves];
    for bar in 0..lay.bars {
        let (from, to) = (bar as f64 * bar_beats, (bar + 1) as f64 * bar_beats);
        x.push_str(&format!("    <measure number=\"{}\">\n", bar + 1));
        if bar == 0 {
            let mode = lay.key.as_deref().and_then(|k| Key::parse(k).ok()).map_or("major", |k| if k.minor { "minor" } else { "major" });
            x.push_str(&format!("      <attributes><divisions>{TICKS}</divisions><key><fifths>{}</fifths><mode>{mode}</mode></key><time><beats>{}</beats><beat-type>4</beat-type></time>", lay.fifths, lay.beats_per_bar));
            if staves > 1 {
                x.push_str(&format!("<staves>{staves}</staves>"));
            }
            for (i, s) in lay.staves.iter().enumerate() {
                let (sign, line) = if s.clef == "treble" { ("G", 2) } else { ("F", 4) };
                x.push_str(&format!("<clef number=\"{}\"><sign>{sign}</sign><line>{line}</line></clef>", i + 1));
            }
            x.push_str("</attributes>\n");
            x.push_str(&format!(
                "      <direction placement=\"above\"><direction-type><metronome><beat-unit>quarter</beat-unit><per-minute>{}</per-minute></metronome></direction-type><sound tempo=\"{}\"/></direction>\n",
                (bpm * 100.0).round() / 100.0,
                (bpm * 100.0).round() / 100.0
            ));
        }
        for (si, s) in lay.staves.iter().enumerate() {
            if si > 0 {
                x.push_str(&format!("      <backup><duration>{}</duration></backup>\n", ticks(bar_beats)));
            }
            for e in s.events.iter().filter(|e| e.start >= from - EPS && e.start < to - EPS) {
                let dur = ticks(e.length);
                let staff = if staves > 1 { format!("<staff>{}</staff>", si + 1) } else { String::new() };
                let tm = if e.triplet { "<time-modification><actual-notes>3</actual-notes><normal-notes>2</normal-notes></time-modification>" } else { "" };
                let dots = "<dot/>".repeat(e.dots as usize);
                if e.rest {
                    let measure = if e.whole_bar { " measure=\"yes\"" } else { "" };
                    let ty = if e.whole_bar { String::new() } else { format!("<type>{}</type>{dots}{tm}", type_name(e.value)) };
                    x.push_str(&format!("      <note><rest{measure}/><duration>{dur}</duration><voice>{}</voice>{ty}{staff}</note>\n", si * 4 + 1));
                    tied_in[si].clear();
                    continue;
                }
                let mut now_tied = HashSet::new();
                for (hi, h) in e.heads.iter().enumerate() {
                    let chord = if hi > 0 { "<chord/>" } else { "" };
                    let alter = if h.alter != 0 { format!("<alter>{}</alter>", h.alter) } else { String::new() };
                    let stop = tied_in[si].contains(&h.pitch);
                    let mut tie = String::new();
                    let mut tied = String::new();
                    if stop {
                        tie.push_str("<tie type=\"stop\"/>");
                        tied.push_str("<tied type=\"stop\"/>");
                    }
                    if h.tie {
                        tie.push_str("<tie type=\"start\"/>");
                        tied.push_str("<tied type=\"start\"/>");
                        now_tied.insert(h.pitch);
                    }
                    let acc = match h.acc {
                        Some(-2) => "<accidental>flat-flat</accidental>",
                        Some(-1) => "<accidental>flat</accidental>",
                        Some(0) => "<accidental>natural</accidental>",
                        Some(1) => "<accidental>sharp</accidental>",
                        Some(2) => "<accidental>double-sharp</accidental>",
                        _ => "",
                    };
                    let stem = if e.value >= 2 { format!("<stem>{}</stem>", if e.stem_up { "up" } else { "down" }) } else { String::new() };
                    let notations = if tied.is_empty() { String::new() } else { format!("<notations>{tied}</notations>") };
                    x.push_str(&format!(
                        "      <note>{chord}<pitch><step>{}</step>{alter}<octave>{}</octave></pitch><duration>{dur}</duration>{tie}<voice>{}</voice><type>{}</type>{dots}{acc}{tm}{stem}{staff}{notations}</note>\n",
                        LETTERS[h.letter as usize],
                        h.octave,
                        si * 4 + 1,
                        type_name(e.value)
                    ));
                }
                tied_in[si] = now_tied;
            }
        }
        x.push_str("    </measure>\n");
    }
    x.push_str("  </part>\n</score-partwise>\n");
    Ok(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(notes: &[(u8, f64, f64)]) -> MidiPart {
        MidiPart { notes: notes.iter().map(|&(pitch, start, length)| Note { pitch, start, length, velocity: 100 }).collect(), ..Default::default() }
    }

    fn key(s: &str) -> Key {
        Key::parse(s).unwrap()
    }

    #[test]
    fn key_signatures_and_spelling_follow_the_key() {
        assert_eq!(["C Major", "G Major", "D Major", "F Major", "Eb Major", "A minor", "E minor", "D minor", "F# Major", "Eb minor", "B Major", "Db Major"].map(|k| key_fifths(&key(k))), [0, 1, 2, -1, -3, 0, 1, -1, 6, -6, 5, -5]);
        let name = |p: u8, k: Option<&str>| {
            let (l, a, o) = spell(p, k.map(key).as_ref());
            format!("{}{}{o}", LETTERS[l as usize], match a { -2 => "bb", -1 => "b", 1 => "#", 2 => "##", _ => "" })
        };
        assert_eq!([61, 63, 66, 68, 70].map(|p| name(p, None)), ["C#4", "Eb4", "F#4", "Ab4", "Bb4"]);
        assert_eq!([70, 61, 63, 66, 68].map(|p| name(p, Some("A minor"))), ["Bb4", "C#4", "D#4", "F#4", "G#4"]);
        assert_eq!(name(63, Some("G Major")), "Eb4");
        assert_eq!(name(73, Some("Eb Major")), "Db5");
        assert_eq!(name(66, Some("G Major")), "F#4");
        assert_eq!(name(65, Some("G Major")), "F4");
        assert_eq!(name(70, Some("F Major")), "Bb4");
        assert_eq!(name(63, Some("Eb Major")), "Eb4");
        assert_eq!(name(61, Some("D minor")), "C#4", "leading tone of D minor is raised, not Db");
        assert_eq!(name(68, Some("A minor")), "G#4");
        assert_eq!(name(65, Some("F# Major")), "E#4");
        assert_eq!(name(60, Some("Db Major")), "C4");
        assert_eq!(name(71, Some("Eb minor")), "Cb5", "six flats: B4 is Cb5");
    }

    #[test]
    fn a_simple_bar_gets_its_note_values_clef_and_accidentals() {
        // G major: G4 quarter, F#4 quarter (in the key: no accidental), F4 half (natural)
        let l = layout(&part(&[(67, 0.0, 1.0), (66, 1.0, 1.0), (65, 2.0, 2.0)]), 4, Some("G Major"));
        assert_eq!((l.fifths, l.bars, l.detected, l.staves.len()), (1, 1, false, 1));
        let s = &l.staves[0];
        assert_eq!(s.clef, "treble");
        let got: Vec<(f64, u8, Option<i8>, i32)> = s.events.iter().map(|e| (e.start, e.value, e.heads[0].acc, e.heads[0].pos)).collect();
        assert_eq!(got, vec![(0.0, 4, None, 2), (1.0, 4, None, 1), (2.0, 2, Some(0), 1)]);
        // a second F# after the natural needs its sharp back; in the next bar the key applies again
        let l = layout(&part(&[(65, 0.0, 1.0), (66, 1.0, 1.0), (66, 4.0, 4.0)]), 4, Some("G Major"));
        let accs: Vec<Option<i8>> = l.staves[0].events.iter().filter(|e| !e.rest).map(|e| e.heads[0].acc).collect();
        assert_eq!(accs, vec![Some(0), Some(1), None]);
    }

    #[test]
    fn notes_over_a_barline_are_tied_and_gaps_are_rests() {
        // a half note starting on beat 4 of a 4/4 bar, then silence to the end of bar 3
        let l = layout(&part(&[(60, 3.0, 2.0), (64, 8.0, 0.5)]), 4, Some("C Major"));
        assert_eq!(l.bars, 3);
        let ev: Vec<(f64, bool, u8, u8, bool)> = l.staves[0].events.iter().map(|e| (e.start, e.rest, e.value, e.dots, e.heads.first().is_some_and(|h| h.tie))).collect();
        assert_eq!(
            ev,
            vec![
                (0.0, true, 2, 1, false), // dotted half rest
                (3.0, false, 4, 0, true), // C tied over the barline
                (4.0, false, 4, 0, false),
                (5.0, true, 4, 0, false), // quarter + half rest to fill bar 2
                (6.0, true, 2, 0, false),
                (8.0, false, 8, 0, false),
                (8.5, true, 8, 0, false),
                (9.0, true, 4, 0, false),
                (10.0, true, 2, 0, false),
            ]
        );
        // a bar with nothing in it is one whole-bar rest
        let l = layout(&part(&[(60, 4.0, 4.0)]), 4, None);
        assert!(l.staves[0].events[0].whole_bar);
    }

    #[test]
    fn triplets_are_found_per_beat_and_sixteenths_elsewhere() {
        let t = 1.0 / 3.0;
        let l = layout(&part(&[(72, 0.0, t), (74, t, t), (76, 2.0 * t, t), (77, 1.0, 0.25), (79, 1.25, 0.75), (81, 2.0, 2.0)]), 4, Some("C Major"));
        let ev: Vec<(f64, u8, u8, bool)> = l.staves[0].events.iter().map(|e| ((e.start * 1000.0).round() / 1000.0, e.value, e.dots, e.triplet)).collect();
        assert_eq!(ev, vec![(0.0, 8, 0, true), (0.333, 8, 0, true), (0.667, 8, 0, true), (1.0, 16, 0, false), (1.25, 8, 1, false), (2.0, 2, 0, false)]);
        // nearly-on-grid playing is rounded
        let l = layout(&part(&[(60, 0.02, 0.97), (62, 1.01, 0.48)]), 4, None);
        assert_eq!(l.staves[0].events[0].start, 0.0);
        assert_eq!((l.staves[0].events[1].start, l.staves[0].events[1].value), (1.0, 8));
    }

    #[test]
    fn wide_parts_use_a_grand_staff_and_overlaps_tie() {
        // a bass whole note under a melody of two halves
        let l = layout(&part(&[(48, 0.0, 4.0), (72, 0.0, 2.0), (74, 2.0, 2.0)]), 4, Some("C Major"));
        assert_eq!(l.staves.iter().map(|s| s.clef).collect::<Vec<_>>(), vec!["treble", "bass"]);
        assert_eq!(l.staves[1].events.len(), 1);
        assert_eq!(l.staves[1].events[0].heads[0].pos, 3, "C3 is the second space of the bass staff");
        // a bass note held under treble triplets keeps its plain value
        let t = 1.0 / 3.0;
        let l = layout(&part(&[(48, 0.0, 4.0), (72, 1.0, t), (74, 1.0 + t, t), (76, 1.0 + 2.0 * t, t)]), 4, Some("C Major"));
        assert_eq!(l.staves[1].events.iter().map(|e| (e.value, e.heads.len())).collect::<Vec<_>>(), vec![(1, 1)]);
        assert_eq!(l.staves[0].events.iter().filter(|e| e.triplet).count(), 3);
        // one staff, sustained note under moving notes: split and tied
        let l = layout(&part(&[(60, 0.0, 2.0), (64, 1.0, 1.0)]), 4, Some("C Major"));
        assert_eq!(l.staves[0].clef, "treble");
        let e = &l.staves[0].events;
        assert_eq!(e[0].heads.len(), 1);
        assert!(e[0].heads[0].tie);
        assert_eq!(e[1].heads.iter().map(|h| h.pitch).collect::<Vec<_>>(), vec![60, 64]);
        assert!(!e[1].heads[0].tie);
        assert_eq!(e[1].heads[0].acc, None);
        let low = layout(&part(&[(40, 0.0, 1.0)]), 3, None);
        assert_eq!((low.staves[0].clef, low.staves[0].events[0].heads[0].pos), ("bass", -2), "E2 sits on the first ledger line below");
        assert!(layout(&MidiPart { drums: true, ..part(&[(36, 0.0, 1.0)]) }, 4, None).drums);
    }

    #[test]
    fn the_key_is_detected_from_the_notes_without_a_mix_key() {
        let scale: Vec<(u8, f64, f64)> = [62, 64, 66, 67, 69, 71, 73, 74, 62, 66, 69, 62].iter().enumerate().map(|(i, &p)| (p, i as f64, 1.0)).collect();
        let l = layout(&part(&scale), 4, None);
        assert!(l.detected);
        assert_eq!(l.key.as_deref(), Some("D Major"));
        assert_eq!(l.fifths, 2);
    }

    fn press(p: &MidiPart, st: &StepState, k: StepKey, len: f64, key: Option<&str>) -> (MidiPart, StepState) {
        let o = step(p, st, &k, len, key, 90).unwrap();
        (o.part, o.state)
    }

    fn letter(c: char) -> StepKey {
        StepKey::Letter { letter: c, chord: false }
    }

    #[test]
    fn step_input_enters_notes_rests_and_chords_at_the_cursor() {
        let (p, s) = (part(&[]), StepState::default());
        // G major: F means F#; letters go to the nearest octave (G4 → A4 → F#4 → D4)
        let (p, s) = press(&p, &s, letter('g'), 1.0, Some("G Major"));
        let (p, s) = press(&p, &s, letter('A'), 0.5, Some("G Major"));
        let (p, s) = press(&p, &s, letter('F'), 0.5, Some("G Major"));
        let (p, s) = press(&p, &s, StepKey::Rest, 1.0, Some("G Major"));
        let (p, s) = press(&p, &s, letter('D'), 2.0 / 3.0, Some("G Major"));
        let (p, s) = press(&p, &s, StepKey::Letter { letter: 'F', chord: true }, 1.0, Some("G Major"));
        let (p, s) = press(&p, &s, StepKey::Letter { letter: 'A', chord: true }, 1.0, Some("G Major"));
        let got: Vec<(u8, f64, f64)> = p.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        let t = 0.666667;
        assert_eq!(got, vec![(67, 0.0, 1.0), (69, 1.0, 0.5), (66, 1.5, 0.5), (62, 3.0, t), (66, 3.0, t), (69, 3.0, t)]);
        assert_eq!(s.cursor, 3.666667);
        assert!(p.notes.iter().all(|n| n.velocity == 90));
        // sharpen and drop an octave on the last note
        let (p, s) = press(&p, &s, StepKey::Shift { semitones: 1 }, 1.0, None);
        let (p, s) = press(&p, &s, StepKey::Shift { semitones: -12 }, 1.0, None);
        assert_eq!(s.last.as_ref().unwrap().pitch, 58);
        assert!(p.notes.iter().any(|n| n.pitch == 58 && n.start == 3.0));
        // Backspace removes the chord, then steps back over the rest, then deletes F#
        let (p, s) = press(&p, &s, StepKey::Back, 1.0, None);
        assert_eq!((p.notes.len(), s.cursor), (3, 3.0));
        let (p, s) = press(&p, &s, StepKey::Back, 1.0, None);
        assert_eq!((p.notes.len(), s.cursor), (3, 2.0));
        let (p, s) = press(&p, &s, StepKey::Back, 1.0, None);
        assert_eq!((p.notes.len(), s.cursor), (2, 1.5));
        // without a key, letters are naturals; an exact pitch from a keyboard is kept as is
        let (p, s) = press(&p, &s, letter('F'), 0.5, None);
        assert_eq!(p.notes.last().map(|n| n.pitch), Some(65));
        let (p, _) = press(&p, &s, StepKey::Pitch { pitch: 30, chord: false }, 0.5, None);
        assert!(p.notes.iter().any(|n| n.pitch == 30 && n.start == 2.0));
        assert!(step(&p, &StepState::default(), &letter('H'), 1.0, None, 90).is_err());
        assert!(step(&p, &StepState::default(), &StepKey::Shift { semitones: 1 }, 1.0, None, 90).is_err());
        assert!(step(&p, &StepState::default(), &letter('C'), 0.0, None, 90).is_err());
    }

    #[test]
    fn step_input_overwrites_the_same_key_but_keeps_other_notes() {
        let p = part(&[(60, 0.0, 4.0), (67, 1.0, 1.0)]);
        let st = StepState { cursor: 1.0, last: None };
        let (p, _) = press(&p, &st, StepKey::Pitch { pitch: 67, chord: false }, 0.5, None);
        let (p, _) = press(&p, &StepState { cursor: 2.0, last: None }, StepKey::Pitch { pitch: 60, chord: false }, 1.0, None);
        let got: Vec<(u8, f64, f64)> = p.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(got, vec![(60, 0.0, 2.0), (67, 1.0, 0.5), (60, 2.0, 1.0)]);
    }

    #[test]
    fn musicxml_export_reads_back_as_the_same_notes() {
        let t = 1.0 / 3.0;
        let mut p = part(&[
            (67, 0.0, 1.5),
            (66, 1.5, 0.5),
            (72, 2.0, t),
            (74, 2.0 + t, t),
            (75, 2.0 + 2.0 * t, t),
            (76, 3.0, 2.0), // over the barline
            (48, 4.0, 4.0), // bass staff
            (79, 6.0, 0.25),
            (78, 6.25, 0.25),
        ]);
        p.program = 40;
        let x = export_musicxml("Violin & piano <test>", &p, 132.5, 4, Some("G Major")).unwrap();
        let back = super::super::musicxml::import(x.as_bytes()).unwrap();
        assert_eq!(back.bpm, Some(132.5));
        assert_eq!(back.beats_per_bar, Some(4));
        assert_eq!(back.key.as_deref(), Some("G Major"));
        assert_eq!(back.title.as_deref(), Some("Violin & piano <test>"));
        let (name, q) = &back.parts[0];
        assert_eq!((name.as_str(), q.program), ("Violin & piano <test>", 40));
        let got: Vec<(u8, f64, f64)> = q.notes.iter().map(|n| (n.pitch, (n.start * 1e6).round() / 1e6, (n.length * 1e6).round() / 1e6)).collect();
        let mut want: Vec<(u8, f64, f64)> = p.notes.iter().map(|n| (n.pitch, (n.start * 1e6).round() / 1e6, (n.length * 1e6).round() / 1e6)).collect();
        want.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        assert_eq!(got, want);
        assert!(export_musicxml("d", &MidiPart { drums: true, ..p.clone() }, 120.0, 4, None).is_err());
        assert!(export_musicxml("e", &part(&[]), 120.0, 4, None).is_err());
    }

    /// The G5 acceptance score survives import → MusicXML export → import for every part (its
    /// notes are on the grid, so rounding changes nothing; voices come back merged and tied).
    #[test]
    fn the_acceptance_score_round_trips_through_export() {
        let src = super::super::musicxml::import(include_bytes!("../../tests/fixtures/g5_acceptance.musicxml")).unwrap();
        for (name, p) in &src.parts {
            let x = export_musicxml(name, p, src.bpm.unwrap(), 4, src.key.as_deref()).unwrap();
            let back = super::super::musicxml::import(x.as_bytes()).unwrap();
            let r = |n: &Note| (n.pitch, (n.start * 1e6).round() as i64, (n.length * 1e6).round() as i64, n.velocity);
            assert_eq!(back.parts[0].1.notes.iter().map(r).collect::<Vec<_>>(), p.notes.iter().map(|n| (n.pitch, (n.start * 1e6).round() as i64, (n.length * 1e6).round() as i64, 100)).collect::<Vec<_>>(), "{name}");
        }
        // the melody (G3 and up) fits one treble staff; triplets in beat 2 and beats 11–12
        let lay = layout(&src.parts[0].1, 4, src.key.as_deref());
        assert_eq!(lay.staves.iter().map(|s| s.clef).collect::<Vec<_>>(), vec!["treble"]);
        let trip: Vec<f64> = lay.staves[0].events.iter().filter(|e| e.triplet).map(|e| (e.start * 1000.0).round() / 1000.0).collect();
        assert_eq!(trip, vec![1.0, 1.333, 1.667, 10.0, 10.667, 11.333]);
    }
}
