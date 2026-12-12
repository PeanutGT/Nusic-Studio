//! MIDI tracks (milestone E6d): notes on the mix's beat grid, played by a SoundFont synthesizer.
//!
//! A MIDI track holds one instrument (a General MIDI program, or the drum kit) and its notes.
//! Note times are in beats from the first bar (the mix tempo's `offset`), so changing the tempo
//! keeps the music in time. Rust renders the notes to audio with `rustysynth` (pure Rust); from
//! there a MIDI track is like any other track: EQ, effects, automation, gain, pan, master.
//! `.mid` files can be imported (one part per track and channel) and a part exported.

use super::chords::{self, ChordMark};
use super::mix::Tempo;
use super::post::audio::Audio;
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const MAX_NOTES: usize = 8192;
/// Latest beat a note may start on (about 34 minutes at 120 BPM).
pub const MAX_BEAT: f64 = 4096.0;
/// Seconds rendered after the last note ends, for the instrument's release.
pub const TAIL_SECS: f64 = 2.0;
pub const DRUM_CHANNEL: i32 = 9;
const PPQ: u16 = 480;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// MIDI key, 0..127 (60 = middle C).
    pub pitch: u8,
    /// Beats from the first bar.
    pub start: f64,
    /// Beats.
    pub length: f64,
    #[serde(default = "d_velocity")]
    pub velocity: u8,
}

fn d_velocity() -> u8 {
    100
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MidiPart {
    /// General MIDI program 0..127 (ignored for drums).
    #[serde(default)]
    pub program: u8,
    /// Play on the drum channel (General MIDI kit: one sound per key).
    #[serde(default)]
    pub drums: bool,
    /// SoundFont file in `<workspace>/soundfonts/`; none = the default bank.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soundfont: Option<String>,
    #[serde(default)]
    pub notes: Vec<Note>,
}

impl MidiPart {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(name) = &self.soundfont {
            super::soundfont::check_name(name)?;
        }
        if self.program > 127 {
            return Err(format!("program {} is outside 0..127", self.program));
        }
        if self.notes.len() > MAX_NOTES {
            return Err(format!("too many notes ({}, at most {MAX_NOTES})", self.notes.len()));
        }
        for n in &self.notes {
            if n.pitch > 127 || n.velocity == 0 || n.velocity > 127 {
                return Err(format!("bad note (pitch {}, velocity {})", n.pitch, n.velocity));
            }
            if !(n.start.is_finite() && n.start >= 0.0 && n.start <= MAX_BEAT) || !(n.length.is_finite() && n.length > 0.0 && n.length <= MAX_BEAT) {
                return Err(format!("bad note timing (start {}, length {})", n.start, n.length));
            }
        }
        Ok(())
    }

    /// Beat where the last note ends.
    pub fn end_beat(&self) -> f64 {
        self.notes.iter().map(|n| n.start + n.length).fold(0.0, f64::max)
    }
}

/// Seconds on the mix timeline of a beat position.
pub fn beat_secs(beat: f64, tempo: &Tempo) -> f64 {
    tempo.offset + beat * 60.0 / tempo.bpm
}

/// Render a part to stereo audio starting at timeline 0, through the note ends plus `TAIL_SECS`.
/// An empty part renders to nothing.
pub fn render(part: &MidiPart, tempo: &Tempo, sr: u32, sf: &Arc<SoundFont>) -> Result<Audio, String> {
    part.validate()?;
    if part.notes.is_empty() {
        return Ok(Audio { sr, frames: vec![] });
    }
    let mut settings = SynthesizerSettings::new(sr as i32);
    // the track's own effects (E6c) do reverb; keep the synth dry so that stays in one place
    settings.enable_reverb_and_chorus = false;
    let mut synth = Synthesizer::new(sf, &settings).map_err(|e| format!("cannot start the synthesizer: {e:?}"))?;
    let ch = if part.drums { DRUM_CHANNEL } else { 0 };
    if !part.drums {
        synth.process_midi_message(ch, 0xC0, part.program as i32, 0);
    }
    let frame = |beat: f64| (beat_secs(beat, tempo) * sr as f64).round().max(0.0) as usize;
    // (frame, on?, key, velocity); at the same frame note-offs go first so a repeated key restarts
    let mut events: Vec<(usize, bool, i32, i32)> = part
        .notes
        .iter()
        .flat_map(|n| [(frame(n.start), true, n.pitch as i32, n.velocity as i32), (frame(n.start + n.length).max(frame(n.start) + 1), false, n.pitch as i32, 0)])
        .collect();
    events.sort_by_key(|e| (e.0, e.1));
    let total = frame(part.end_beat()) + (TAIL_SECS * sr as f64) as usize;
    let (mut left, mut right) = (vec![0f32; total], vec![0f32; total]);
    let mut at = 0;
    for (f, on, key, vel) in events {
        let f = f.min(total);
        if f > at {
            synth.render(&mut left[at..f], &mut right[at..f]);
            at = f;
        }
        if on {
            synth.note_on(ch, key, vel);
        } else {
            synth.note_off(ch, key);
        }
    }
    if at < total {
        synth.render(&mut left[at..], &mut right[at..]);
    }
    Ok(Audio { sr, frames: left.into_iter().zip(right).map(|(l, r)| [l, r]).collect() })
}

/// What `import` found in a `.mid` file.
#[derive(Debug, Clone, Serialize)]
pub struct Imported {
    /// The file's first tempo, if it sets one.
    pub bpm: Option<f64>,
    /// One part per track and channel that has notes, with a name for display.
    pub parts: Vec<(String, MidiPart)>,
    /// Marker events whose text is a chord name (H2), in beats.
    pub chords: Vec<ChordMark>,
}

/// Read a Standard MIDI File. Beats are quarter notes (the file's ticks per beat).
pub fn import(bytes: &[u8]) -> Result<Imported, String> {
    use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
    let smf = Smf::parse(bytes).map_err(|e| format!("not a MIDI file: {e}"))?;
    let Timing::Metrical(tpb) = smf.header.timing else { return Err("MIDI files timed in SMPTE frames are not supported".into()) };
    let tpb = tpb.as_int().max(1) as f64;
    let mut bpm = None;
    let mut parts = vec![];
    let mut marks: Vec<ChordMark> = vec![];
    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut name = String::new();
        // per channel: program, open notes (key -> (start tick, velocity)), finished notes
        let mut program = [0u8; 16];
        let mut open: Vec<Vec<(u8, u64, u8)>> = vec![vec![]; 16];
        let mut notes: Vec<Vec<Note>> = vec![vec![]; 16];
        let mut tick = 0u64;
        let close = |open: &mut Vec<(u8, u64, u8)>, notes: &mut Vec<Note>, key: u8, tick: u64| {
            if let Some(i) = open.iter().position(|o| o.0 == key) {
                let (k, s, v) = open.remove(i);
                notes.push(Note { pitch: k, start: s as f64 / tpb, length: ((tick - s).max(1)) as f64 / tpb, velocity: v.max(1) });
            }
        };
        for ev in track {
            tick += ev.delta.as_int() as u64;
            match ev.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) if bpm.is_none() => bpm = Some(60_000_000.0 / us.as_int().max(1) as f64),
                TrackEventKind::Meta(MetaMessage::TrackName(n)) => name = String::from_utf8_lossy(n).trim().to_string(),
                TrackEventKind::Meta(MetaMessage::Marker(text)) => {
                    let text = String::from_utf8_lossy(text).trim().to_string();
                    let beat = tick as f64 / tpb;
                    if chords::parse(&text).is_ok() && beat <= MAX_BEAT && !marks.iter().any(|m| (m.beat - beat).abs() < 1e-9) && marks.len() < chords::MAX_CHORDS {
                        marks.push(ChordMark { beat, name: text });
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let c = channel.as_int() as usize;
                    match message {
                        MidiMessage::ProgramChange { program: p } => program[c] = p.as_int(),
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            close(&mut open[c], &mut notes[c], key.as_int(), tick);
                            open[c].push((key.as_int(), tick, vel.as_int()));
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => close(&mut open[c], &mut notes[c], key.as_int(), tick),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for c in 0..16 {
            for (k, ..) in open[c].clone() {
                close(&mut open[c], &mut notes[c], k, tick);
            }
            if notes[c].is_empty() {
                continue;
            }
            let mut n = std::mem::take(&mut notes[c]);
            n.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
            n.truncate(MAX_NOTES);
            let label = if name.is_empty() { format!("Track {}", ti + 1) } else { name.clone() };
            let label = if c as i32 == DRUM_CHANNEL { format!("{label} (drums)") } else { label };
            parts.push((label, MidiPart { program: program[c], drums: c as i32 == DRUM_CHANNEL, soundfont: None, notes: n }));
        }
    }
    if parts.is_empty() {
        return Err("the MIDI file has no notes".into());
    }
    marks.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    Ok(Imported { bpm, parts, chords: marks })
}

/// Marker meta events (FF 06) with the chord names at their beats (H2): DAWs show them on their
/// marker ruler. Order key 0, like the other meta events at a tick.
fn chord_markers<'a>(chords: &'a [ChordMark], tick: impl Fn(f64) -> u64) -> Vec<(u64, u8, midly::TrackEventKind<'a>)> {
    chords.iter().map(|c| (tick(c.beat), 0, midly::TrackEventKind::Meta(midly::MetaMessage::Marker(c.name.trim().as_bytes())))).collect()
}

/// Write a part as a one-track Standard MIDI File at the mix tempo, with the chord track as
/// markers.
pub fn export(part: &MidiPart, tempo: &Tempo, chords: &[ChordMark]) -> Result<Vec<u8>, String> {
    use midly::num::{u4, u7, u15, u24, u28};
    use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
    part.validate()?;
    chords::validate(chords, None)?;
    let ch = u4::new(if part.drums { DRUM_CHANNEL as u8 } else { 0 });
    let tick = |beat: f64| (beat * PPQ as f64).round().max(0.0) as u64;
    let mut timed: Vec<(u64, u8, TrackEventKind)> = vec![
        (0, 0, TrackEventKind::Meta(MetaMessage::Tempo(u24::new((60_000_000.0 / tempo.bpm).round() as u32)))),
        (0, 0, TrackEventKind::Meta(MetaMessage::TimeSignature(tempo.beats_per_bar.min(255) as u8, 2, 24, 8))),
    ];
    timed.extend(chord_markers(chords, tick));
    if !part.drums {
        timed.push((0, 1, TrackEventKind::Midi { channel: ch, message: MidiMessage::ProgramChange { program: u7::new(part.program) } }));
    }
    for n in &part.notes {
        let (s, e) = (tick(n.start), tick(n.start + n.length).max(tick(n.start) + 1));
        timed.push((s, 3, TrackEventKind::Midi { channel: ch, message: MidiMessage::NoteOn { key: u7::new(n.pitch), vel: u7::new(n.velocity) } }));
        timed.push((e, 2, TrackEventKind::Midi { channel: ch, message: MidiMessage::NoteOff { key: u7::new(n.pitch), vel: u7::new(0) } }));
    }
    timed.sort_by_key(|t| (t.0, t.1));
    let mut last = 0;
    let mut track: Vec<TrackEvent> = timed
        .into_iter()
        .map(|(t, _, kind)| {
            let delta = u28::new((t - last) as u32);
            last = t;
            TrackEvent { delta, kind }
        })
        .collect();
    track.push(TrackEvent { delta: u28::new(0), kind: TrackEventKind::Meta(MetaMessage::EndOfTrack) });
    let mut smf = Smf::new(Header::new(Format::SingleTrack, Timing::Metrical(u15::new(PPQ))));
    smf.tracks.push(track);
    let mut out = vec![];
    smf.write_std(&mut out).map_err(|e| format!("cannot write MIDI: {e}"))?;
    Ok(out)
}

/// Write several parts as a multi-track (Type 1) Standard MIDI File: a tempo track (with the
/// chord track as markers), then one named track per part. Drum parts play on channel 10, the
/// others on channels 1–16 in order (skipping 10).
pub fn export_tracks(parts: &[(String, MidiPart)], tempo: &Tempo, chords: &[ChordMark]) -> Result<Vec<u8>, String> {
    use midly::num::{u4, u7, u15, u24, u28};
    use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
    if parts.is_empty() {
        return Err("no MIDI tracks to export".into());
    }
    for (_, p) in parts {
        p.validate()?;
    }
    chords::validate(chords, None)?;
    let tick = |beat: f64| (beat * PPQ as f64).round().max(0.0) as u64;
    fn finish(mut timed: Vec<(u64, u8, TrackEventKind<'_>)>) -> Vec<TrackEvent<'_>> {
        timed.sort_by_key(|t| (t.0, t.1));
        let mut last = 0;
        let mut track: Vec<TrackEvent> = timed
            .into_iter()
            .map(|(t, _, kind)| {
                let delta = u28::new((t - last) as u32);
                last = t;
                TrackEvent { delta, kind }
            })
            .collect();
        track.push(TrackEvent { delta: u28::new(0), kind: TrackEventKind::Meta(MetaMessage::EndOfTrack) });
        track
    }
    let mut smf = Smf::new(Header::new(Format::Parallel, Timing::Metrical(u15::new(PPQ))));
    let mut conductor = vec![
        (0, 0, TrackEventKind::Meta(MetaMessage::Tempo(u24::new((60_000_000.0 / tempo.bpm).round() as u32)))),
        (0, 0, TrackEventKind::Meta(MetaMessage::TimeSignature(tempo.beats_per_bar.min(255) as u8, 2, 24, 8))),
    ];
    conductor.extend(chord_markers(chords, tick));
    smf.tracks.push(finish(conductor));
    let mut next = 0u8;
    for (name, part) in parts {
        let ch = if part.drums {
            DRUM_CHANNEL as u8
        } else {
            let c = next;
            next = if next + 1 == DRUM_CHANNEL as u8 { next + 2 } else { next + 1 } % 16;
            c
        };
        let ch = u4::new(ch);
        let mut timed = vec![(0, 0, TrackEventKind::Meta(MetaMessage::TrackName(name.as_bytes())))];
        if !part.drums {
            timed.push((0, 1, TrackEventKind::Midi { channel: ch, message: MidiMessage::ProgramChange { program: u7::new(part.program) } }));
        }
        for n in &part.notes {
            let (s, e) = (tick(n.start), tick(n.start + n.length).max(tick(n.start) + 1));
            timed.push((s, 3, TrackEventKind::Midi { channel: ch, message: MidiMessage::NoteOn { key: u7::new(n.pitch), vel: u7::new(n.velocity) } }));
            timed.push((e, 2, TrackEventKind::Midi { channel: ch, message: MidiMessage::NoteOff { key: u7::new(n.pitch), vel: u7::new(0) } }));
        }
        smf.tracks.push(finish(timed));
    }
    let mut out = vec![];
    smf.write_std(&mut out).map_err(|e| format!("cannot write MIDI: {e}"))?;
    Ok(out)
}

/// Rendered MIDI tracks kept so that moving a fader does not re-run the synthesizer.
#[derive(Default)]
pub struct RenderCache {
    entries: std::sync::Mutex<Vec<(String, Arc<Audio>)>>,
}

impl RenderCache {
    pub fn get(&self, part: &MidiPart, tempo: &Tempo, sr: u32, sf: impl FnOnce() -> Result<Arc<SoundFont>, String>) -> Result<Arc<Audio>, String> {
        let key = format!("{sr}|{}|{}", serde_json::to_string(tempo).unwrap_or_default(), serde_json::to_string(part).unwrap_or_default());
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = entries.iter().position(|(k, _)| *k == key) {
            let hit = entries.remove(i);
            entries.push(hit.clone());
            return Ok(hit.1);
        }
        drop(entries);
        let audio = Arc::new(if part.notes.is_empty() { Audio { sr, frames: vec![] } } else { render(part, tempo, sr, &sf()?)? });
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.push((key, audio.clone()));
        if entries.len() > 16 {
            entries.remove(0);
        }
        Ok(audio)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempo() -> Tempo {
        Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 }
    }

    fn part(notes: &[(u8, f64, f64)]) -> MidiPart {
        MidiPart { program: 0, drums: false, soundfont: None, notes: notes.iter().map(|&(pitch, start, length)| Note { pitch, start, length, velocity: 100 }).collect() }
    }

    #[test]
    fn notes_are_checked() {
        assert!(part(&[(60, 0.0, 1.0)]).validate().is_ok());
        for bad in [part(&[(128, 0.0, 1.0)]), part(&[(60, -1.0, 1.0)]), part(&[(60, 0.0, 0.0)]), part(&[(60, f64::NAN, 1.0)])] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        let mut quiet = part(&[(60, 0.0, 1.0)]);
        quiet.notes[0].velocity = 0;
        assert!(quiet.validate().is_err());
        let n: Note = serde_json::from_value(serde_json::json!({"pitch": 64, "start": 1.5, "length": 0.5})).unwrap();
        assert_eq!(n.velocity, 100);
    }

    #[test]
    fn beats_follow_tempo_and_offset() {
        let t = Tempo { bpm: 90.0, beats_per_bar: 3, offset: 0.5 };
        assert!((beat_secs(3.0, &t) - 2.5).abs() < 1e-12);
        assert_eq!(part(&[(60, 2.0, 1.5), (64, 0.0, 1.0)]).end_beat(), 3.5);
    }

    #[test]
    fn export_then_import_gives_the_same_notes() {
        let mut p = part(&[(60, 0.0, 1.0), (64, 1.0, 0.5), (67, 1.5, 2.25), (60, 4.0, 1.0)]);
        p.program = 24;
        p.notes[2].velocity = 70;
        let t = Tempo { bpm: 96.0, beats_per_bar: 3, offset: 0.0 };
        let bytes = export(&p, &t, &[]).unwrap();
        let got = import(&bytes).unwrap();
        assert!((got.bpm.unwrap() - 96.0).abs() < 0.01);
        assert_eq!(got.parts.len(), 1);
        assert_eq!(got.parts[0].1, p);
        let mut drums = part(&[(36, 0.0, 0.25), (38, 1.0, 0.25)]);
        drums.drums = true;
        let back = import(&export(&drums, &t, &[]).unwrap()).unwrap();
        assert!(back.parts[0].1.drums && back.parts[0].0.contains("drums"));
    }

    #[test]
    fn a_mix_exports_as_one_named_track_per_part() {
        let mut drums = part(&[(36, 0.0, 0.25), (38, 1.0, 0.25)]);
        drums.drums = true;
        let mut bass = part(&[(40, 0.0, 1.0)]);
        bass.program = 33;
        let parts: Vec<(String, MidiPart)> = vec![("鼓 MIDI".into(), drums.clone()), ("貝斯 MIDI".into(), bass.clone()), ("其他 MIDI".into(), part(&[(60, 2.0, 1.0)]))];
        let bytes = export_tracks(&parts, &tempo(), &[]).unwrap();
        let smf = midly::Smf::parse(&bytes).unwrap();
        assert_eq!((smf.header.format, smf.tracks.len()), (midly::Format::Parallel, 4), "tempo track + 3");
        let name = |t: &Vec<midly::TrackEvent>| t.iter().find_map(|e| match e.kind {
            midly::TrackEventKind::Meta(midly::MetaMessage::TrackName(n)) => Some(String::from_utf8_lossy(n).into_owned()),
            _ => None,
        });
        assert_eq!(name(&smf.tracks[2]).as_deref(), Some("貝斯 MIDI"));
        let channels = |t: &Vec<midly::TrackEvent>| t.iter().find_map(|e| match e.kind { midly::TrackEventKind::Midi { channel, .. } => Some(channel.as_int()), _ => None });
        assert_eq!([channels(&smf.tracks[1]), channels(&smf.tracks[2]), channels(&smf.tracks[3])], [Some(9), Some(0), Some(1)]);
        // our own importer reads it back: one part per track, the drums on the drum channel
        let back = import(&bytes).unwrap();
        assert_eq!(back.parts.len(), 3);
        assert!(back.parts.iter().any(|(_, p)| p.drums && p.notes.len() == 2));
        assert!(back.parts.iter().any(|(_, p)| p.program == 33 && p.notes == bass.notes));
        assert!(export_tracks(&[], &tempo(), &[]).is_err());
    }

    fn markers(t: &[midly::TrackEvent]) -> Vec<(u64, String)> {
        let mut tick = 0u64;
        t.iter()
            .filter_map(|e| {
                tick += e.delta.as_int() as u64;
                match e.kind {
                    midly::TrackEventKind::Meta(midly::MetaMessage::Marker(m)) => Some((tick, String::from_utf8_lossy(m).into_owned())),
                    _ => None,
                }
            })
            .collect()
    }

    #[test]
    fn chord_markers_go_into_single_and_multi_track_files() {
        let chords: Vec<ChordMark> = [(0.0, "C"), (4.0, "G/B"), (8.0, "Am"), (12.0, "F"), (14.5, "N.C.")].iter().map(|&(beat, name)| ChordMark { beat, name: name.into() }).collect();
        let p = part(&[(60, 0.0, 4.0), (59, 4.0, 4.0)]);
        let one = export(&p, &tempo(), &chords).unwrap();
        let smf = midly::Smf::parse(&one).unwrap();
        let want: Vec<(u64, String)> = vec![(0, "C".into()), (1920, "G/B".into()), (3840, "Am".into()), (5760, "F".into()), (6960, "N.C.".into())];
        assert_eq!(markers(&smf.tracks[0]), want);
        let back = import(&one).unwrap();
        assert_eq!(back.chords, chords);
        assert_eq!(back.parts[0].1, p, "the notes are unchanged by the markers");
        let multi = export_tracks(&[("a".into(), p.clone()), ("b".into(), part(&[(48, 0.0, 1.0)]))], &tempo(), &chords).unwrap();
        let smf = midly::Smf::parse(&multi).unwrap();
        assert_eq!(markers(&smf.tracks[0]), want, "markers sit in the tempo track");
        assert!(markers(&smf.tracks[1]).is_empty());
        assert_eq!(import(&multi).unwrap().chords, chords);
        // markers that are not chord names are ignored on import; bad chord names refuse export
        assert!(export(&p, &tempo(), &[ChordMark { beat: 0.0, name: "Verse".into() }]).is_err());
        assert!(import(&export(&p, &tempo(), &[]).unwrap()).unwrap().chords.is_empty());
    }

    #[test]
    fn import_refuses_junk_and_files_without_notes() {
        assert!(import(b"not midi").is_err());
        assert!(import(&export(&part(&[]), &tempo(), &[]).unwrap()).is_err());
    }

    #[test]
    fn the_cache_skips_the_synth_for_empty_parts_and_repeats() {
        let c = RenderCache::default();
        let a = c.get(&part(&[]), &tempo(), 48000, || Err("no soundfont needed".into())).unwrap();
        assert!(a.frames.is_empty());
    }

    /// Renders with the real GeneralUser GS bank when it is present (set NUSIC_TEST_SF2).
    #[test]
    #[ignore]
    fn renders_notes_where_they_start_with_a_real_soundfont() {
        let path = std::env::var("NUSIC_TEST_SF2").expect("set NUSIC_TEST_SF2");
        let sf = Arc::new(SoundFont::new(&mut std::fs::File::open(path).unwrap()).unwrap());
        let a = render(&part(&[(60, 1.0, 1.0)]), &tempo(), 48000, &sf).unwrap();
        assert_eq!(a.len(), 48000 + 96000, "the note ends at beat 2 (1 s), plus the tail");
        let loud = |r: std::ops::Range<usize>| a.frames[r].iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!(loud(0..23_000) < 1e-4, "silent before beat 1 (0.5 s)");
        assert!(loud(24_100..48_000) > 0.01, "sounding during the note");
    }
}
