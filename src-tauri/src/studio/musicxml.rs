//! MusicXML import (milestone G5): a score from a notation program (MuseScore, Dorico, Finale,
//! Sibelius…) becomes MIDI tracks of the mix (E6d model: notes in quarter-note beats from bar 1).
//!
//! - `.musicxml`/`.xml` (plain) and `.mxl` (zipped, located through `META-INF/container.xml`).
//! - Only `score-partwise` (what every notation program writes by default).
//! - One MIDI part per `<score-part>`: its voices and staves are merged into that part.
//! - Times come from `<duration>` / `<divisions>` with exact fractions, so triplets and other
//!   tuplets land exactly (the notation's `<time-modification>` is already in the duration).
//! - Ties are merged into one note; `<chord/>`, `<backup>`, `<forward>` and rests move the cursor
//!   as written. Grace and cue notes are skipped (they take no written time) and counted.
//! - Transposing instruments: `<transpose>` (chromatic + octave-change) gives sounding pitch.
//! - Tempo: `<sound tempo>` (quarter notes per minute), else a `<metronome>` mark. Time and key
//!   signatures and every tempo are listed with their beat; the mix grid (E6b) has one tempo and
//!   one bar length, so the caller uses the first ones (the same rule as `.mid` import) and shows
//!   the later changes.
//! - A pickup bar (first bar shorter than its time signature) is padded at the front so that bar
//!   lines fall on the mix grid's bars.
//! - GM program from `<midi-program>` (1-based in MusicXML); percussion parts (MIDI channel 10,
//!   `<unpitched>` notes or a percussion clef) become drum parts, with `<midi-unpitched>` keys.
//! - Velocity from `<sound dynamics>` (percent of forte = 90) or a note's `dynamics` attribute.
//!   Repeats and endings are not expanded (notes are read in written order).

use super::chords::Key;
use super::midi::{MAX_BEAT, MAX_NOTES, MidiPart, Note};
use serde::Serialize;
use std::collections::HashMap;

/// An exact fraction of a quarter note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Q {
    n: i64,
    d: i64,
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs().max(1) } else { gcd(b, a % b) }
}

impl Q {
    const ZERO: Q = Q { n: 0, d: 1 };
    fn new(n: i64, d: i64) -> Q {
        let d = if d == 0 { 1 } else { d };
        let g = gcd(n, d);
        let s = if d < 0 { -1 } else { 1 };
        Q { n: s * n / g, d: s * d / g }
    }
    fn add(self, o: Q) -> Q {
        Q::new(self.n * o.d + o.n * self.d, self.d * o.d)
    }
    fn sub(self, o: Q) -> Q {
        Q::new(self.n * o.d - o.n * self.d, self.d * o.d)
    }
    fn f(self) -> f64 {
        self.n as f64 / self.d as f64
    }
    fn max(self, o: Q) -> Q {
        if self.n * o.d >= o.n * self.d { self } else { o }
    }
    fn lt(self, o: Q) -> bool {
        self.n * o.d < o.n * self.d
    }
}

// ---- a small element tree over quick-xml ---------------------------------------------------

#[derive(Debug, Default)]
struct El {
    name: String,
    attrs: Vec<(String, String)>,
    kids: Vec<El>,
    text: String,
}

impl El {
    fn child(&self, name: &str) -> Option<&El> {
        self.kids.iter().find(|k| k.name == name)
    }
    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a El> + 'a {
        self.kids.iter().filter(move |k| k.name == name)
    }
    fn has(&self, name: &str) -> bool {
        self.child(name).is_some()
    }
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
    fn text_of(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.trim())
    }
    fn num(&self, name: &str) -> Option<f64> {
        self.text_of(name).and_then(leading_number)
    }
}

/// The number at the start of a text ("120", "c. 120" → 120, "96.5").
fn leading_number(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let digit = b.iter().position(|c| c.is_ascii_digit())?;
    let from = if digit > 0 && b[digit - 1] == b'.' { digit - 1 } else { digit };
    let from = if from > 0 && b[from - 1] == b'-' { from - 1 } else { from };
    let s = &s[from..];
    let end = s.char_indices().find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && c == '-'))).map_or(s.len(), |(i, _)| i);
    s[..end].parse().ok().filter(|v: &f64| v.is_finite())
}

fn parse_xml(text: &str) -> Result<El, String> {
    use quick_xml::events::Event;
    use quick_xml::XmlVersion;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut stack: Vec<El> = vec![El::default()];
    let bad = |e: &dyn std::fmt::Display| format!("not valid XML: {e}");
    let open = |e: &quick_xml::events::BytesStart| -> Result<El, String> {
        let mut el = El { name: e.local_name().as_ref().to_string(), ..Default::default() };
        for a in e.attributes() {
            let a = a.map_err(|e| bad(&e))?;
            let v = a.normalized_value(XmlVersion::Implicit1_0).map_err(|e| bad(&e))?;
            el.attrs.push((a.key.local_name().as_ref().to_string(), v.into_owned()));
        }
        Ok(el)
    };
    loop {
        match reader.read_event().map_err(|e| bad(&e))? {
            Event::Start(e) => stack.push(open(&e)?),
            Event::Empty(e) => {
                let el = open(&e)?;
                stack.last_mut().expect("root").kids.push(el);
            }
            Event::End(_) => {
                let el = stack.pop().expect("open element");
                stack.last_mut().ok_or("not valid XML: unbalanced tags")?.kids.push(el);
            }
            Event::Text(t) => stack.last_mut().expect("root").text.push_str(&t.xml10_content()),
            Event::CData(t) => stack.last_mut().expect("root").text.push_str(&&t.into_inner()),
            Event::GeneralRef(r) => {
                let ch = match r.resolve_char_ref().map_err(|e| bad(&e))? {
                    Some(c) => c,
                    None => match &*r {
                        "lt" => '<',
                        "gt" => '>',
                        "amp" => '&',
                        "apos" => '\'',
                        "quot" => '"',
                        _ => continue,
                    },
                };
                stack.last_mut().expect("root").text.push(ch);
            }
            Event::Eof => break,
            _ => {}
        }
        if stack.len() > 64 {
            return Err("not valid XML: nested too deeply".into());
        }
    }
    if stack.len() != 1 {
        return Err("not valid XML: the file ends inside an element".into());
    }
    stack.pop().expect("root").kids.into_iter().next().ok_or_else(|| "the file has no XML element".into())
}

/// Bytes to text: UTF-8 (with or without BOM) or UTF-16 with a BOM (Finale and older Sibelius).
fn decode_text(bytes: &[u8]) -> Result<String, String> {
    let utf16 = |be: bool| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
        String::from_utf16(&units).map_err(|_| "the file is not valid UTF-16 text".to_string())
    };
    match bytes {
        [0xFF, 0xFE, ..] => utf16(false),
        [0xFE, 0xFF, ..] => utf16(true),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).map_err(|_| "the file is not valid UTF-8 text".into()),
        _ => String::from_utf8(bytes.to_vec()).map_err(|_| "the file is not valid UTF-8 text".into()),
    }
}

/// The score document inside an `.mxl` archive: the container's first root file, else the first
/// `.musicxml`/`.xml` outside `META-INF`.
fn unzip_score(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("not a valid .mxl archive: {e}"))?;
    let mut read = |name: &str| -> Option<Vec<u8>> {
        let mut f = zip.by_name(name).ok()?;
        if f.size() > 64 << 20 {
            return None;
        }
        let mut out = vec![];
        f.read_to_end(&mut out).ok()?;
        Some(out)
    };
    let from_container = read("META-INF/container.xml")
        .and_then(|c| decode_text(&c).ok())
        .and_then(|c| parse_xml(&c).ok())
        .and_then(|c| c.child("rootfiles")?.children("rootfile").find_map(|r| r.attr("full-path").map(String::from)));
    if let Some(path) = from_container {
        if let Some(b) = read(&path) {
            return Ok(b);
        }
    }
    let names: Vec<String> = zip.file_names().map(String::from).collect();
    let name = names
        .into_iter()
        .filter(|n| !n.starts_with("META-INF/") && (n.ends_with(".musicxml") || n.ends_with(".xml")))
        .min()
        .ok_or("the .mxl archive has no score")?;
    let mut f = zip.by_name(&name).map_err(|e| format!("cannot read {name} in the .mxl archive: {e}"))?;
    let mut out = vec![];
    f.read_to_end(&mut out).map_err(|e| format!("cannot read {name} in the .mxl archive: {e}"))?;
    Ok(out)
}

// ---- what the import returns ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TempoMark {
    pub beat: f64,
    /// Quarter notes per minute.
    pub bpm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimeMark {
    pub beat: f64,
    pub beats: u32,
    pub beat_type: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeyMark {
    pub beat: f64,
    /// Sounding key as key detection spells it ("Eb Major", "E minor").
    pub key: String,
}

/// Counts of what the import left out, for the message after importing.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Skipped {
    pub grace: usize,
    pub cue: usize,
    /// Notes past `MAX_NOTES` per part or past `MAX_BEAT`.
    pub over_limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScoreImport {
    pub title: Option<String>,
    /// First tempo (quarter notes per minute), as `.mid` import's `bpm`.
    pub bpm: Option<f64>,
    /// Quarter notes per bar of the first time signature, when it is a whole number (6/8 → 3).
    pub beats_per_bar: Option<u32>,
    /// First key signature (sounding).
    pub key: Option<String>,
    pub tempos: Vec<TempoMark>,
    pub times: Vec<TimeMark>,
    pub keys: Vec<KeyMark>,
    /// Quarter notes added before a pickup bar so bar 2 starts on a full bar.
    pub pickup_pad: f64,
    pub parts: Vec<(String, MidiPart)>,
    pub skipped: Skipped,
}

// ---- reading ---------------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
struct Instrument {
    program: Option<u8>,
    channel: Option<u8>,
    unpitched: Option<u8>,
}

#[derive(Debug, Default)]
struct PartInfo {
    name: String,
    instruments: Vec<(String, Instrument)>,
}

#[derive(Debug, Clone)]
struct RawNote {
    start: Q,
    length: Q,
    pitch: i32,
    velocity: u8,
    tie_start: bool,
    tie_stop: bool,
}

#[derive(Debug, Default)]
struct RawMeasure {
    len: Q,
    notes: Vec<RawNote>,
    tempos: Vec<(Q, f64)>,
    times: Vec<(Q, u32, u32)>,
    /// (offset, tonic pitch class (sounding), minor)
    keys: Vec<(Q, u8, bool)>,
}

impl Default for Q {
    fn default() -> Self {
        Q::ZERO
    }
}

#[derive(Debug, Default)]
struct RawPart {
    measures: Vec<RawMeasure>,
    drums: bool,
    transposes: bool,
}

const STEP_PC: [(char, i32); 7] = [('C', 0), ('D', 2), ('E', 4), ('F', 5), ('G', 7), ('A', 9), ('B', 11)];

fn step_pc(s: &str) -> Option<i32> {
    let c = s.trim().chars().next()?.to_ascii_uppercase();
    STEP_PC.iter().find(|p| p.0 == c).map(|p| p.1)
}

/// Major-key tonic of a key signature (fifths), as a pitch class.
fn fifths_tonic(fifths: i32) -> i32 {
    (fifths * 7).rem_euclid(12)
}

/// Quarter notes of a note value name (`quarter` → 1).
fn unit_quarters(t: &str) -> Option<f64> {
    Some(match t.trim() {
        "breve" => 8.0,
        "whole" => 4.0,
        "half" => 2.0,
        "quarter" => 1.0,
        "eighth" => 0.5,
        "16th" => 0.25,
        "32nd" => 0.125,
        _ => return None,
    })
}

fn velocity_of(dynamics: f64) -> u8 {
    (dynamics * 0.9).round().clamp(1.0, 127.0) as u8
}

fn read_part(part: &El, info: &PartInfo, skipped: &mut Skipped) -> RawPart {
    let mut out = RawPart::default();
    let mut divisions: i64 = 1;
    let mut transpose = 0i32;
    let mut velocity = 100u8;
    let first_inst = info.instruments.first().map(|i| i.1.clone()).unwrap_or_default();
    out.drums = first_inst.channel == Some(10);
    for m in part.children("measure") {
        let mut rm = RawMeasure::default();
        let mut pos = Q::ZERO;
        let mut last_start = Q::ZERO;
        let dur = |el: &El, div: i64| -> Q { Q::new(el.num("duration").unwrap_or(0.0).round().max(0.0) as i64, div.max(1)) };
        for el in &m.kids {
            match el.name.as_str() {
                "attributes" => {
                    if let Some(d) = el.num("divisions") {
                        divisions = (d.round() as i64).max(1);
                    }
                    if let Some(t) = el.child("transpose") {
                        transpose = t.num("chromatic").unwrap_or(0.0).round() as i32 + 12 * t.num("octave-change").unwrap_or(0.0).round() as i32;
                        out.transposes |= transpose != 0;
                    }
                    if let Some(k) = el.child("key").filter(|k| k.has("fifths")) {
                        let fifths = k.num("fifths").unwrap_or(0.0).round() as i32;
                        let minor = k.text_of("mode").is_some_and(|m| m.eq_ignore_ascii_case("minor"));
                        let tonic = (fifths_tonic(fifths) + if minor { 9 } else { 0 } + transpose).rem_euclid(12) as u8;
                        rm.keys.push((pos, tonic, minor));
                    }
                    if let Some(t) = el.child("time") {
                        // composite signatures ("3+2") add up
                        let beats: u32 = t.text_of("beats").map(|b| b.split('+').filter_map(|x| x.trim().parse::<u32>().ok()).sum()).unwrap_or(0);
                        let beat_type = t.num("beat-type").unwrap_or(0.0) as u32;
                        if beats > 0 && beat_type > 0 {
                            rm.times.push((pos, beats, beat_type));
                        }
                    }
                    if el.children("clef").any(|c| c.text_of("sign") == Some("percussion")) {
                        out.drums = true;
                    }
                }
                "direction" | "sound" => {
                    let sound = if el.name == "sound" { Some(el) } else { el.child("sound") };
                    let at = el.child("offset").map_or(pos, |o| pos.add(Q::new(leading_number(&o.text).unwrap_or(0.0).round() as i64, divisions))).max(Q::ZERO);
                    let mut tempo = sound.and_then(|s| s.attr("tempo")).and_then(leading_number);
                    if tempo.is_none() {
                        tempo = el.children("direction-type").find_map(|d| {
                            let mm = d.child("metronome")?;
                            let unit = unit_quarters(mm.text_of("beat-unit")?)?;
                            let dots = mm.children("beat-unit-dot").count() as i32;
                            let dotted = (0..dots).fold((unit, unit), |(sum, add), _| (sum + add / 2.0, add / 2.0)).0;
                            Some(mm.num("per-minute")? * dotted)
                        });
                    }
                    if let Some(t) = tempo.filter(|t| *t > 0.0) {
                        rm.tempos.push((at, t));
                    }
                    if let Some(d) = sound.and_then(|s| s.attr("dynamics")).and_then(leading_number) {
                        velocity = velocity_of(d);
                    }
                }
                "backup" => pos = pos.sub(dur(el, divisions)).max(Q::ZERO),
                "forward" => {
                    pos = pos.add(dur(el, divisions));
                    rm.len = rm.len.max(pos);
                }
                "note" => {
                    if el.has("grace") {
                        skipped.grace += 1;
                        continue;
                    }
                    let d = dur(el, divisions);
                    let start = if el.has("chord") { last_start } else { pos };
                    if !el.has("chord") {
                        last_start = pos;
                        pos = pos.add(d);
                    }
                    rm.len = rm.len.max(pos);
                    if el.has("cue") {
                        skipped.cue += 1;
                        continue;
                    }
                    if el.has("rest") {
                        continue;
                    }
                    let pitch = if let Some(p) = el.child("pitch") {
                        let (Some(pc), Some(oct)) = (p.text_of("step").and_then(step_pc), p.num("octave")) else { continue };
                        (oct as i32 + 1) * 12 + pc + p.num("alter").unwrap_or(0.0).round() as i32 + transpose
                    } else if let Some(u) = el.child("unpitched") {
                        out.drums = true;
                        let inst = el.child("instrument").and_then(|i| i.attr("id")).and_then(|id| info.instruments.iter().find(|x| x.0 == id)).map(|x| &x.1);
                        match inst.and_then(|i| i.unpitched).or(first_inst.unpitched) {
                            Some(k) => k as i32,
                            None => {
                                let (Some(pc), Some(oct)) = (u.text_of("display-step").and_then(step_pc), u.num("display-octave")) else { continue };
                                (oct as i32 + 1) * 12 + pc
                            }
                        }
                    } else {
                        continue;
                    };
                    if !(0..=127).contains(&pitch) || d.n <= 0 {
                        continue;
                    }
                    let ties = |kind: &str| el.children("tie").any(|t| t.attr("type") == Some(kind)) || el.child("notations").is_some_and(|n| n.children("tied").any(|t| t.attr("type") == Some(kind)));
                    let vel = el.attr("dynamics").and_then(leading_number).map_or(velocity, velocity_of);
                    rm.notes.push(RawNote { start, length: d, pitch, velocity: vel, tie_start: ties("start"), tie_stop: ties("stop") });
                }
                _ => {}
            }
        }
        out.measures.push(rm);
    }
    out
}

fn part_list(root: &El) -> HashMap<String, PartInfo> {
    let mut out = HashMap::new();
    let Some(list) = root.child("part-list") else { return out };
    for sp in list.children("score-part") {
        let Some(id) = sp.attr("id") else { continue };
        let name = sp.text_of("part-name").filter(|n| !n.is_empty()).or_else(|| sp.text_of("part-abbreviation")).unwrap_or("").to_string();
        let mut instruments: Vec<(String, Instrument)> = sp.children("score-instrument").filter_map(|s| Some((s.attr("id")?.to_string(), Instrument::default()))).collect();
        for mi in sp.children("midi-instrument") {
            let iid = mi.attr("id").unwrap_or("").to_string();
            let inst = Instrument {
                program: mi.num("midi-program").map(|p| (p.round() as i64 - 1).clamp(0, 127) as u8),
                channel: mi.num("midi-channel").map(|c| c.round().clamp(1.0, 16.0) as u8),
                unpitched: mi.num("midi-unpitched").map(|u| (u.round() as i64 - 1).clamp(0, 127) as u8),
            };
            match instruments.iter_mut().find(|x| x.0 == iid) {
                Some(x) => x.1 = inst,
                None => instruments.push((iid, inst)),
            }
        }
        out.insert(id.to_string(), PartInfo { name, instruments });
    }
    out
}

/// Notes in global quarter-note time with ties merged (a tied note continues one of the same
/// pitch that ends exactly where it starts).
fn merge_ties(mut raw: Vec<RawNote>) -> Vec<RawNote> {
    raw.sort_by(|a, b| a.start.f().total_cmp(&b.start.f()));
    let mut out: Vec<RawNote> = vec![];
    // (pitch, index in out) of notes waiting for their tie to continue
    let mut open: Vec<(i32, usize)> = vec![];
    for n in raw {
        let cont = if n.tie_stop { open.iter().position(|&(p, i)| p == n.pitch && out[i].start.add(out[i].length) == n.start) } else { None };
        match cont {
            Some(k) => {
                let (_, i) = open.remove(k);
                out[i].length = out[i].length.add(n.length);
                if n.tie_start {
                    open.push((n.pitch, i));
                }
            }
            None => {
                if n.tie_start {
                    open.push((n.pitch, out.len()));
                }
                out.push(n);
            }
        }
    }
    out
}

/// Read a MusicXML score (`.musicxml`, `.xml` or zipped `.mxl`).
pub fn import(bytes: &[u8]) -> Result<ScoreImport, String> {
    let doc = if bytes.starts_with(b"PK\x03\x04") { unzip_score(bytes)? } else { bytes.to_vec() };
    let root = parse_xml(&decode_text(&doc)?)?;
    match root.name.as_str() {
        "score-partwise" => {}
        "score-timewise" => return Err("score-timewise MusicXML is not supported; export the score again from the notation program (it writes score-partwise by default)".into()),
        other => return Err(format!("not a MusicXML score (the document is <{other}>)")),
    }
    let infos = part_list(&root);
    let mut skipped = Skipped::default();
    let raws: Vec<(String, RawPart)> = root
        .children("part")
        .enumerate()
        .map(|(i, p)| {
            let id = p.attr("id").unwrap_or("");
            let empty = PartInfo::default();
            let info = infos.get(id).unwrap_or(&empty);
            let name = if info.name.is_empty() { format!("Part {}", i + 1) } else { info.name.clone() };
            (name, read_part(p, info, &mut skipped))
        })
        .collect();
    if raws.is_empty() {
        return Err("the score has no parts".into());
    }
    // bar starts: each bar is as long as its longest part (parts agree in a well-formed score)
    let bars = raws.iter().map(|(_, r)| r.measures.len()).max().unwrap_or(0);
    let mut starts = Vec::with_capacity(bars);
    let mut at = Q::ZERO;
    for b in 0..bars {
        starts.push(at);
        let len = raws.iter().filter_map(|(_, r)| r.measures.get(b)).fold(Q::ZERO, |m, x| m.max(x.len));
        at = at.add(len);
    }
    let first_time = raws.iter().find_map(|(_, r)| r.measures.first()?.times.first().map(|t| (t.1, t.2)));
    // pickup: pad so that the second bar starts on a full bar
    let mut pad = Q::ZERO;
    if let (Some((beats, beat_type)), true) = (first_time, bars > 1) {
        let full = Q::new(4 * beats as i64, beat_type as i64);
        let first = starts[1];
        if first.lt(full) && first.n > 0 {
            pad = full.sub(first);
        }
    }
    let global = |b: usize, off: Q| starts[b].add(off).add(pad);

    let mut tempos: Vec<TempoMark> = vec![];
    let mut times: Vec<TimeMark> = vec![];
    let mut keys: Vec<KeyMark> = vec![];
    // keys: prefer a pitched part that does not transpose (its written key is the sounding key)
    let mut key_order: Vec<usize> = (0..raws.len()).collect();
    key_order.sort_by_key(|&i| (raws[i].1.drums, raws[i].1.transposes));
    for (_, r) in &raws {
        for (b, m) in r.measures.iter().enumerate() {
            for &(off, bpm) in &m.tempos {
                let beat = global(b, off).f();
                if !tempos.iter().any(|t| (t.beat - beat).abs() < 1e-9) {
                    tempos.push(TempoMark { beat, bpm });
                }
            }
            for &(off, beats, beat_type) in &m.times {
                let beat = global(b, off).f();
                if !times.iter().any(|t| (t.beat - beat).abs() < 1e-9) {
                    times.push(TimeMark { beat, beats, beat_type });
                }
            }
        }
    }
    for &pi in &key_order {
        if raws[pi].1.drums {
            continue;
        }
        for (b, m) in raws[pi].1.measures.iter().enumerate() {
            for &(off, tonic, minor) in &m.keys {
                let beat = global(b, off).f();
                if !keys.iter().any(|k| (k.beat - beat).abs() < 1e-9) {
                    keys.push(KeyMark { beat, key: Key { tonic, minor }.name() });
                }
            }
        }
    }
    let by_beat = |a: f64, b: f64| a.total_cmp(&b);
    tempos.sort_by(|a, b| by_beat(a.beat, b.beat));
    times.sort_by(|a, b| by_beat(a.beat, b.beat));
    keys.sort_by(|a, b| by_beat(a.beat, b.beat));
    // drop repeated marks that change nothing
    tempos.dedup_by(|b, a| (a.bpm - b.bpm).abs() < 1e-9);
    times.dedup_by(|b, a| (a.beats, a.beat_type) == (b.beats, b.beat_type));
    keys.dedup_by(|b, a| a.key == b.key);

    let mut parts = vec![];
    for (pi, (name, r)) in raws.iter().enumerate() {
        let raw: Vec<RawNote> = r
            .measures
            .iter()
            .enumerate()
            .flat_map(|(b, m)| m.notes.iter().map(move |n| RawNote { start: global(b, n.start), ..n.clone() }))
            .collect();
        let mut notes: Vec<Note> = merge_ties(raw)
            .into_iter()
            .map(|n| Note { pitch: n.pitch as u8, start: n.start.f(), length: n.length.f(), velocity: n.velocity })
            .collect();
        notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)).then(b.length.total_cmp(&a.length)));
        // two voices on the same key at the same time sound once (keep the longer)
        notes.dedup_by(|b, a| a.pitch == b.pitch && (a.start - b.start).abs() < 1e-9);
        let before = notes.len();
        notes.retain(|n| n.start <= MAX_BEAT && n.length <= MAX_BEAT);
        notes.truncate(MAX_NOTES);
        skipped.over_limit += before - notes.len();
        if notes.is_empty() {
            continue;
        }
        let id = root.children("part").nth(pi).and_then(|p| p.attr("id")).unwrap_or("");
        let program = infos.get(id).and_then(|i| i.instruments.first()).and_then(|i| i.1.program).unwrap_or(0);
        parts.push((name.clone(), MidiPart { program: if r.drums { 0 } else { program }, drums: r.drums, soundfont: None, notes }));
    }
    if parts.is_empty() {
        return Err("the score has no notes".into());
    }
    let title = root
        .child("work")
        .and_then(|w| w.text_of("work-title"))
        .or_else(|| root.text_of("movement-title"))
        .filter(|t| !t.is_empty())
        .map(String::from);
    let beats_per_bar = times.first().and_then(|t| {
        let q = 4 * t.beats;
        (q % t.beat_type == 0 && q / t.beat_type > 0).then(|| q / t.beat_type)
    });
    Ok(ScoreImport {
        title,
        bpm: tempos.first().map(|t| t.bpm),
        beats_per_bar,
        key: keys.first().map(|k| k.key.clone()),
        tempos,
        times,
        keys,
        pickup_pad: pad.f(),
        parts,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/g5_acceptance.musicxml");

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// (pitch, start, length, velocity), compared note by note.
    fn assert_notes(got: &[Note], want: &[(u8, f64, f64, u8)]) {
        let got: Vec<(u8, f64, f64, u8)> = got.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        assert_eq!(got.len(), want.len(), "note count\n got {got:?}\nwant {want:?}");
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            assert!(g.0 == w.0 && close(g.1, w.1) && close(g.2, w.2) && g.3 == w.3, "note {i}: got {g:?}, want {w:?}");
        }
    }

    /// G5 acceptance: two parts (one with two voices), a key change, triplets, a tie across a
    /// barline, a chord, a grace note, a transposing instrument and different divisions per part.
    #[test]
    fn the_acceptance_score_imports_note_for_note() {
        let s = import(FIXTURE.as_bytes()).unwrap();
        assert_eq!(s.title.as_deref(), Some("G5 test & fixture"));
        assert_eq!(s.bpm, Some(96.0));
        assert_eq!(s.beats_per_bar, Some(4));
        assert_eq!(s.key.as_deref(), Some("G Major"));
        assert_eq!(s.tempos, vec![TempoMark { beat: 0.0, bpm: 96.0 }, TempoMark { beat: 8.0, bpm: 120.0 }]);
        assert_eq!(s.times, vec![TimeMark { beat: 0.0, beats: 4, beat_type: 4 }, TimeMark { beat: 12.0, beats: 3, beat_type: 4 }]);
        assert_eq!(s.keys, vec![KeyMark { beat: 0.0, key: "G Major".into() }, KeyMark { beat: 8.0, key: "Eb Major".into() }]);
        assert_eq!(s.pickup_pad, 0.0);
        assert_eq!(s.skipped, Skipped { grace: 1, cue: 0, over_limit: 0 });
        assert_eq!(s.parts.len(), 2);

        let (name, melody) = &s.parts[0];
        assert_eq!(name, "Melody");
        assert_eq!((melody.program, melody.drums), (73, false), "midi-program 74 is 1-based");
        let third = 1.0 / 3.0;
        assert_notes(
            &melody.notes,
            &[
                // bar 1: voice 1 D5, triplet B4 C5 D5, E5; voice 2 G4, F#4 (sound dynamics 80 → 72)
                (67, 0.0, 2.0, 72),
                (74, 0.0, 1.0, 72),
                (71, 1.0, third, 72),
                (72, 1.0 + third, third, 72),
                (74, 1.0 + 2.0 * third, third, 72),
                (66, 2.0, 2.0, 72),
                (76, 2.0, 2.0, 72),
                // bar 2: dotted G5, F#5, E5 tied over the barline into bar 3 (3 beats); voice 2 rests
                (79, 4.0, 1.5, 72),
                (78, 5.5, 0.5, 72),
                (76, 6.0, 3.0, 72),
                // bar 3 (Eb major): voice 2 Eb4 whole; voice 1 Eb5 + G4 chord, grace skipped, triplet quarters
                (63, 8.0, 4.0, 72),
                (67, 9.0, 1.0, 72),
                (75, 9.0, 1.0, 72),
                (70, 10.0, 2.0 * third, 72),
                (72, 10.0 + 2.0 * third, 2.0 * third, 72),
                (74, 10.0 + 4.0 * third, 2.0 * third, 72),
                // bar 4 (3/4): dotted half Eb5; voice 2 forward a beat then Bb3
                (75, 12.0, 3.0, 72),
                (58, 13.0, 2.0, 72),
            ],
        );

        let (name, clarinet) = &s.parts[1];
        assert_eq!(name, "Clarinet in B\u{266D}");
        assert_eq!(clarinet.program, 71);
        // written A4 B4 | C#5 | G4 sound a major second lower
        assert_notes(&clarinet.notes, &[(67, 0.0, 2.0, 100), (69, 2.0, 1.0, 100), (71, 4.0, 4.0, 100), (65, 8.0, 4.0, 100)]);
    }

    #[test]
    fn mxl_archives_are_read_through_their_container() {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(vec![]);
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            z.start_file("mimetype", o).unwrap();
            z.write_all(b"application/vnd.recordare.musicxml").unwrap();
            z.start_file("META-INF/container.xml", o).unwrap();
            z.write_all(br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="music/score.musicxml" media-type="application/vnd.recordare.musicxml+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("music/a-decoy.xml", o).unwrap();
            z.write_all(b"<nothing/>").unwrap();
            z.start_file("music/score.musicxml", o).unwrap();
            z.write_all(FIXTURE.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let s = import(buf.get_ref()).unwrap();
        let plain = import(FIXTURE.as_bytes()).unwrap();
        assert_eq!(s.parts, plain.parts);
    }

    fn score(parts: &str, body: &str) -> String {
        format!(r#"<?xml version="1.0"?><score-partwise version="3.1"><part-list>{parts}</part-list>{body}</score-partwise>"#)
    }

    #[test]
    fn a_pickup_bar_is_padded_onto_the_grid() {
        let x = score(
            r#"<score-part id="P1"><part-name>Tune</part-name></score-part>"#,
            r#"<part id="P1">
              <measure number="0" implicit="yes"><attributes><divisions>2</divisions><time><beats>3</beats><beat-type>4</beat-type></time></attributes>
                <note><pitch><step>G</step><octave>4</octave></pitch><duration>2</duration></note></measure>
              <measure number="1"><note><pitch><step>C</step><octave>5</octave></pitch><duration>6</duration></note></measure>
            </part>"#,
        );
        let s = import(x.as_bytes()).unwrap();
        assert_eq!(s.pickup_pad, 2.0);
        assert_eq!(s.beats_per_bar, Some(3));
        assert_eq!(s.bpm, None);
        assert_notes(&s.parts[0].1.notes, &[(67, 2.0, 1.0, 100), (72, 3.0, 3.0, 100)]);
        assert_eq!(s.times[0].beat, 2.0, "the time signature sits where the pickup starts");
    }

    #[test]
    fn percussion_parts_become_drums_with_their_midi_keys() {
        let x = score(
            r#"<score-part id="D"><part-name>Drumset</part-name>
                 <score-instrument id="D-I36"><instrument-name>Bass Drum</instrument-name></score-instrument>
                 <score-instrument id="D-I39"><instrument-name>Snare</instrument-name></score-instrument>
                 <midi-instrument id="D-I36"><midi-channel>10</midi-channel><midi-program>1</midi-program><midi-unpitched>36</midi-unpitched></midi-instrument>
                 <midi-instrument id="D-I39"><midi-channel>10</midi-channel><midi-program>1</midi-program><midi-unpitched>39</midi-unpitched></midi-instrument>
               </score-part>"#,
            r#"<part id="D"><measure number="1">
                 <attributes><divisions>1</divisions><time><beats>2</beats><beat-type>4</beat-type></time><clef><sign>percussion</sign></clef></attributes>
                 <note><unpitched><display-step>F</display-step><display-octave>4</display-octave></unpitched><duration>1</duration><instrument id="D-I36"/></note>
                 <note><unpitched><display-step>C</display-step><display-octave>5</display-octave></unpitched><duration>1</duration><instrument id="D-I39"/></note>
               </measure></part>"#,
        );
        let s = import(x.as_bytes()).unwrap();
        let p = &s.parts[0].1;
        assert!(p.drums);
        assert_eq!(p.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![35, 38], "midi-unpitched is 1-based");
        assert_eq!(s.beats_per_bar, Some(2));
    }

    #[test]
    fn metronome_marks_dynamics_and_odd_meters() {
        let x = score(
            r#"<score-part id="P1"><part-name></part-name><midi-instrument id="x"><midi-program>41</midi-program></midi-instrument></score-part>"#,
            r#"<part id="P1"><measure number="1">
                 <attributes><divisions>4</divisions><key><fifths>-1</fifths><mode>minor</mode></key><time><beats>5</beats><beat-type>8</beat-type></time></attributes>
                 <direction><direction-type><metronome><beat-unit>quarter</beat-unit><beat-unit-dot/><per-minute>c. 80</per-minute></metronome></direction-type></direction>
                 <note dynamics="50"><pitch><step>D</step><octave>4</octave></pitch><duration>6</duration></note>
                 <note><cue/><pitch><step>E</step><octave>4</octave></pitch><duration>4</duration></note>
               </measure></part>"#,
        );
        let s = import(x.as_bytes()).unwrap();
        assert_eq!(s.bpm, Some(120.0), "dotted quarter = 80 is 120 quarters per minute");
        assert_eq!(s.beats_per_bar, None, "5/8 is not a whole number of quarter notes");
        assert_eq!(s.key.as_deref(), Some("D minor"));
        assert_eq!(s.parts[0].0, "Part 1");
        assert_eq!(s.parts[0].1.program, 40);
        assert_eq!(s.skipped.cue, 1);
        assert_notes(&s.parts[0].1.notes, &[(62, 0.0, 1.5, 45)]);
    }

    #[test]
    fn unison_voices_sound_once_and_utf16_files_read() {
        let x = score(
            r#"<score-part id="P1"><part-name>P</part-name></score-part>"#,
            r#"<part id="P1"><measure number="1"><attributes><divisions>1</divisions></attributes>
                 <note><pitch><step>C</step><octave>4</octave></pitch><duration>1</duration><voice>1</voice></note>
                 <backup><duration>1</duration></backup>
                 <note><pitch><step>C</step><octave>4</octave></pitch><duration>2</duration><voice>2</voice></note>
               </measure></part>"#,
        );
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(x.encode_utf16().flat_map(|u| u.to_le_bytes()));
        let s = import(&utf16).unwrap();
        assert_notes(&s.parts[0].1.notes, &[(60, 0.0, 2.0, 100)]);
    }

    #[test]
    fn junk_and_unsupported_files_are_refused() {
        assert!(import(b"not xml at all <").is_err());
        assert!(import(b"<html><body/></html>").unwrap_err().contains("not a MusicXML score"));
        assert!(import(b"<score-timewise/>").unwrap_err().contains("score-timewise"));
        assert!(import(score("", "").as_bytes()).is_err(), "no parts");
        assert!(import(b"PK\x03\x04broken").is_err());
        assert_eq!(leading_number("c. 120"), Some(120.0));
        assert_eq!(leading_number("-2"), Some(-2.0));
    }
}
