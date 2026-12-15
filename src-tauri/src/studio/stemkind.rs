//! Which transcriber a stem gets, and which General MIDI sound its notes get (milestone E7d).
//!
//! A stem-separation take names each variant's stem: E5 / E7b demucs (`drums`, `bass`, `other`,
//! `vocals`, `guitar`, `piano`) and E6g's finer rows (DrumSep's kit pieces, karaoke's lead and
//! backing vocals, G4's extracted classes, the residual). This table is the one place that says
//! what E7 transcription does with each of them. Pure data and functions, no I/O.

use super::midi::Note;
use serde::Serialize;

/// How a stem is transcribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    /// A whole drum kit: ADTOF finds and classifies the hits.
    Kit,
    /// One piece of the kit (DrumSep): the class is known, only the hits are needed.
    DrumPart,
    /// Anything with pitch.
    Pitched,
    /// What is left after the picked stems (E6g): no single instrument, so skipped by default.
    Residual,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct StemKind {
    pub id: &'static str,
    /// Track name prefix in the mix.
    pub label: &'static str,
    pub family: Family,
    /// GM program before any refinement by the notes (see [`program_for`]); unused for drums.
    pub program: u8,
    /// GM drum key the hits of a kit piece get (DrumPart only, else 0).
    pub drum_note: u8,
    /// The ADTOF class (its GM key: 35 kick, 38 snare, 47 toms, 42 hi-hat, 49 cymbals) a kit piece
    /// keeps when ADTOF is run on it (DrumPart only, else 0).
    pub adtof_class: u8,
    /// basic-pitch's frequency limits, Hz.
    pub range: Option<(f64, f64)>,
    /// Transcribed when the person does not choose the stems.
    pub default_on: bool,
}

const fn kind(id: &'static str, label: &'static str, family: Family, program: u8, drum_note: u8, adtof_class: u8, range: Option<(f64, f64)>) -> StemKind {
    StemKind { id, label, family, program, drum_note, adtof_class, range, default_on: !matches!(family, Family::Residual) }
}

/// Bass: E1 (41 Hz) .. G4 (392 Hz), a little wider.
const BASS: Option<(f64, f64)> = Some((38.0, 400.0));
/// Voice: about E2 (82 Hz) .. C6 (1047 Hz), a little wider.
const VOICE: Option<(f64, f64)> = Some((75.0, 1100.0));

pub const KINDS: [StemKind; 19] = [
    kind("drums", "鼓", Family::Kit, 0, 0, 0, None),
    // GM keys: 36 Bass Drum 1, 38 Acoustic Snare, 47 Low-Mid Tom, 42 Closed Hi-Hat, 51 Ride 1, 49 Crash 1
    kind("kick", "大鼓", Family::DrumPart, 0, 36, 35, None),
    kind("snare", "小鼓", Family::DrumPart, 0, 38, 38, None),
    kind("toms", "筒鼓", Family::DrumPart, 0, 47, 47, None),
    kind("hihat", "腳踏鈸", Family::DrumPart, 0, 42, 42, None),
    kind("ride", "疊音鈸", Family::DrumPart, 0, 51, 49, None),
    kind("crash", "碎音鈸", Family::DrumPart, 0, 49, 49, None),
    kind("bass", "貝斯", Family::Pitched, 33, 0, 0, BASS),
    kind("vocals", "人聲", Family::Pitched, 53, 0, 0, VOICE),
    kind("lead_vocals", "主唱", Family::Pitched, 53, 0, 0, VOICE),
    kind("backing_vocals", "和聲", Family::Pitched, 52, 0, 0, VOICE),
    kind("guitar", "吉他", Family::Pitched, 25, 0, 0, None),
    kind("piano", "鋼琴", Family::Pitched, 0, 0, 0, None),
    kind("other", "其他", Family::Pitched, 0, 0, 0, None),
    kind("strings", "弦樂", Family::Pitched, 48, 0, 0, None),
    kind("brass", "銅管", Family::Pitched, 61, 0, 0, None),
    kind("woodwinds", "木管", Family::Pitched, 73, 0, 0, None),
    kind("synth", "合成器", Family::Pitched, 80, 0, 0, None),
    kind("residual", "殘差", Family::Residual, 0, 0, 0, None),
];

/// A stem name this table does not know is transcribed like "other".
pub fn of(id: &str) -> StemKind {
    KINDS.iter().find(|k| k.id == id).copied().unwrap_or(StemKind { id: "", ..KINDS[13] })
}

pub const ONSET: &str = "onset";
pub const ADTOF: &str = "adtof";
pub const BASIC_PITCH: &str = "basic-pitch";
pub const TRANSKUN: &str = "transkun";

/// The transcribers a stem may use, the default first (before the Transkun check).
pub fn transcribers(k: &StemKind) -> &'static [&'static str] {
    match k.family {
        Family::Kit => &[ADTOF],
        Family::DrumPart => &[ONSET, ADTOF],
        Family::Pitched | Family::Residual => &[BASIC_PITCH, TRANSKUN],
    }
}

/// The transcriber a stem gets when the person does not choose: kit → ADTOF, a kit piece →
/// onset detection, piano → Transkun when installed, everything else → basic-pitch.
pub fn default_transcriber(k: &StemKind, transkun: bool) -> &'static str {
    if k.id == "piano" && transkun { TRANSKUN } else { transcribers(k)[0] }
}

/// Whether the transcriber runs in the Python worker (onset detection runs here, in Rust).
pub fn needs_worker(model: &str) -> bool {
    model != ONSET
}

/// Woodwinds whose lower notes reach below this play below a flute's range (C4): clarinet.
pub const FLUTE_LOW: u8 = 60;
/// Synth whose notes sound this many at a time on average (while any sounds) is a pad.
pub const PAD_POLYPHONY: f64 = 2.5;

/// The GM program for a part's notes. Most kinds have one; two G4 classes are told apart by
/// what the notes measure: woodwinds → Clarinet (71) when the 10th-percentile key is under C4
/// (a flute cannot play there), else Flute (73); synth → Pad 2 (warm, 89) when on average 2.5 or
/// more notes sound together, else Lead 1 (square, 80).
pub fn program_for(k: &StemKind, notes: &[Note]) -> u8 {
    match k.id {
        "woodwinds" if !notes.is_empty() => {
            let mut keys: Vec<u8> = notes.iter().map(|n| n.pitch).collect();
            keys.sort_unstable();
            if keys[(keys.len() - 1) / 10] < FLUTE_LOW { 71 } else { 73 }
        }
        "synth" if !notes.is_empty() => {
            if mean_polyphony(notes) >= PAD_POLYPHONY { 89 } else { 80 }
        }
        _ => k.program,
    }
}

/// Notes sounding at once, averaged over the time when at least one sounds.
pub fn mean_polyphony(notes: &[Note]) -> f64 {
    let mut edges: Vec<(f64, i32)> = notes.iter().flat_map(|n| [(n.start, 1), (n.start + n.length, -1)]).collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (mut now, mut last, mut area, mut busy) = (0i32, 0.0f64, 0.0f64, 0.0f64);
    for (t, d) in edges {
        if now > 0 {
            area += now as f64 * (t - last);
            busy += t - last;
        }
        now += d;
        last = t;
    }
    if busy > 0.0 { area / busy } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(pitch: u8, start: f64, length: f64) -> Note {
        Note { pitch, start, length, velocity: 100 }
    }

    #[test]
    fn every_stem_the_separators_make_has_a_kind() {
        let rows: Vec<&str> = super::super::finesep::ROWS.iter().map(|r| r.id).chain([super::super::finesep::RESIDUAL]).collect();
        for id in rows {
            assert_eq!(of(id).id, id, "{id} is missing from KINDS");
        }
        for id in ["drums", "bass", "other", "vocals", "guitar", "piano"] {
            assert_eq!(of(id).id, id);
        }
        let ids: std::collections::BTreeSet<_> = KINDS.iter().map(|k| k.id).collect();
        assert_eq!(ids.len(), KINDS.len(), "ids are unique");
        // an unknown stem is transcribed like "other"
        let u = of("theremin");
        assert_eq!((u.family, u.program, transcribers(&u)[0]), (Family::Pitched, 0, BASIC_PITCH));
    }

    #[test]
    fn kit_pieces_map_straight_to_their_gm_drum_key() {
        let got: Vec<(&str, u8, u8)> = KINDS.iter().filter(|k| k.family == Family::DrumPart).map(|k| (k.id, k.drum_note, k.adtof_class)).collect();
        assert_eq!(got, [("kick", 36, 35), ("snare", 38, 38), ("toms", 47, 47), ("hihat", 42, 42), ("ride", 51, 49), ("crash", 49, 49)]);
        for k in KINDS.iter().filter(|k| k.family == Family::DrumPart) {
            assert_eq!(transcribers(k), [ONSET, ADTOF]);
            assert_eq!(default_transcriber(k, true), ONSET);
            assert!(k.default_on);
        }
        assert_eq!(transcribers(&of("drums")), [ADTOF]);
    }

    #[test]
    fn pitched_stems_get_their_transcriber_range_and_program() {
        assert_eq!(default_transcriber(&of("piano"), true), TRANSKUN);
        assert_eq!(default_transcriber(&of("piano"), false), BASIC_PITCH);
        for id in ["bass", "guitar", "lead_vocals", "backing_vocals", "strings", "brass", "woodwinds", "synth", "other"] {
            assert_eq!(default_transcriber(&of(id), true), BASIC_PITCH, "{id}");
        }
        assert_eq!(of("bass").range, Some((38.0, 400.0)));
        assert_eq!(of("lead_vocals").range, of("backing_vocals").range);
        assert!(of("lead_vocals").range.unwrap().0 < 82.0 && of("lead_vocals").range.unwrap().1 > 1047.0, "E2..C6");
        let programs: Vec<(&str, u8)> = ["bass", "guitar", "lead_vocals", "backing_vocals", "strings", "brass", "woodwinds", "synth"].iter().map(|id| (*id, of(id).program)).collect();
        assert_eq!(programs, [("bass", 33), ("guitar", 25), ("lead_vocals", 53), ("backing_vocals", 52), ("strings", 48), ("brass", 61), ("woodwinds", 73), ("synth", 80)]);
    }

    #[test]
    fn the_residual_is_skipped_by_default_but_can_be_chosen() {
        let r = of("residual");
        assert!(!r.default_on);
        assert_eq!(transcribers(&r), [BASIC_PITCH, TRANSKUN]);
        assert_eq!(KINDS.iter().filter(|k| !k.default_on).count(), 1);
        assert!(needs_worker(BASIC_PITCH) && needs_worker(ADTOF) && !needs_worker(ONSET));
    }

    #[test]
    fn woodwinds_and_synth_programs_follow_the_notes() {
        let ww = of("woodwinds");
        let high: Vec<Note> = (0..20).map(|i| note(72 + i % 12, i as f64, 0.5)).collect();
        assert_eq!(program_for(&ww, &high), 73, "flute range");
        let mut low = high.clone();
        low.extend((0..5).map(|i| note(52, 30.0 + i as f64, 0.5)));
        assert_eq!(program_for(&ww, &low), 71, "a fifth of the notes below C4: clarinet");
        let mut one_low = high.clone();
        one_low.push(note(50, 40.0, 0.5));
        assert_eq!(program_for(&ww, &one_low), 73, "one stray low note does not decide");
        assert_eq!(program_for(&ww, &[]), 73);

        let synth = of("synth");
        let melody: Vec<Note> = (0..16).map(|i| note(60 + i % 7, i as f64 * 0.5, 0.5)).collect();
        assert_eq!(program_for(&synth, &melody), 80);
        let chords: Vec<Note> = (0..4).flat_map(|i| [60, 64, 67].map(|p| note(p, i as f64 * 2.0, 2.0))).collect();
        assert_eq!(program_for(&synth, &chords), 89);
        assert_eq!(program_for(&of("strings"), &chords), 48);
        assert!((mean_polyphony(&chords) - 3.0).abs() < 1e-9);
        // a gap does not count: two notes then silence then one
        assert!((mean_polyphony(&[note(60, 0.0, 1.0), note(64, 0.0, 1.0), note(60, 5.0, 1.0)]) - 1.5).abs() < 1e-9);
    }
}
