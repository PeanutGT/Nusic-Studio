/**
 * Chord track (milestone H2): chord names on the mix's bar grid, a small editor, preset
 * progressions in the mix's key, a suggestion from the mix's pitch content, and one-click
 * accompaniment patterns that become MIDI tracks. Parsing, presets, suggestion and patterns are
 * in Rust (`studio::chords`); this file only lays them out.
 */
import { invoke } from "@tauri-apps/api/core";
import { useState, type CSSProperties } from "react";
import { t } from "./i18n";
import { errorText, type ChordMark, type ChordPattern, type ChordSuggestion, type KeyInfo, type MidiPart, type Mix, type MixTempo } from "./types";

const NAMES = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
/** The 24 keys as key detection spells them. */
export const KEYS = NAMES.flatMap((n) => [`${n} Major`, `${n} minor`]);
const PATTERNS: ChordPattern[] = ["block", "arpeggio", "bass"];
const NO_CHORD = "N.C.";
const MAX_TRACKS = 8;

type Editing = { beat: number; index: number | null; name: string; err: string };

const sortChords = (cs: ChordMark[]) => [...cs].sort((a, b) => a.beat - b.beat);

/** Each chord with where it ends: the next chord, or the bar line after the last one. */
export function chordSpans(chords: ChordMark[], beatsPerBar: number) {
  const s = sortChords(chords);
  return s.map((c, i) => ({ ...c, end: i + 1 < s.length ? s[i + 1].beat : (Math.floor(c.beat / beatsPerBar + 1e-9) + 1) * beatsPerBar }));
}

export default function ChordTrack({
  mix,
  tempo,
  pps,
  pos,
  info,
  laneStyle,
  onChange,
  onAddTrack,
}: {
  mix: Mix;
  /** The mix tempo, or the default one when the mix has none yet. */
  tempo: MixTempo;
  pps: number;
  pos: number;
  info: KeyInfo | null;
  laneStyle?: CSSProperties;
  /** Change the mix (one undo step); the mix gets the default tempo if it has none. */
  onChange: (fn: (m: Mix) => Mix) => void;
  onAddTrack: (part: MidiPart, name: string) => void;
}) {
  const chords = mix.chords ?? [];
  const bpb = tempo.beats_per_bar;
  const beatLen = 60 / tempo.bpm;
  const [edit, setEdit] = useState<Editing | null>(null);
  const [panel, setPanel] = useState(false);
  const [preset, setPreset] = useState(0);
  const [startBar, setStartBar] = useState(1);
  const [repeat, setRepeat] = useState(1);
  const [pattern, setPattern] = useState<ChordPattern>("block");
  const [busy, setBusy] = useState(false);
  const [sugg, setSugg] = useState<ChordSuggestion | null>(null);
  const [note, setNote] = useState("");
  const [err, setErr] = useState("");
  const flats = info?.flats ?? false;

  const setChords = (fn: (cs: ChordMark[]) => ChordMark[]) => onChange((m) => ({ ...m, chords: sortChords(fn(m.chords ?? [])) }));
  const where = (beat: number) => t.chords.at(Math.floor(beat / bpb) + 1, (beat % bpb) + 1);

  const commit = async (e: Editing, name = e.name) => {
    try {
      const canon = await invoke<string>("chord_check", { name, flats });
      setChords((cs) => {
        const rest = cs.filter((c, i) => i !== e.index && Math.abs(c.beat - e.beat) > 1e-6);
        return [...rest, { beat: e.beat, name: canon }];
      });
      setEdit(null);
    } catch (x) {
      setEdit({ ...e, name, err: errorText(x) });
    }
  };
  const removeChord = (e: Editing) => {
    if (e.index != null) setChords((cs) => cs.filter((_, i) => i !== e.index));
    setEdit(null);
  };

  const applyPreset = () => {
    const p = info?.presets[preset];
    if (!p) return;
    const from = (startBar - 1) * bpb;
    const to = from + p.chords.length * repeat * bpb;
    const laid: ChordMark[] = Array.from({ length: repeat }, (_, r) => p.chords.map((name, i) => ({ beat: from + (r * p.chords.length + i) * bpb, name }))).flat();
    setChords((cs) => [...cs.filter((c) => c.beat < from || c.beat >= to), ...laid]);
    setNote(t.chords.applied(laid.length, startBar, startBar + laid.length - 1));
  };

  const suggest = async () => {
    setBusy(true);
    setErr("");
    setSugg(null);
    try {
      setSugg(await invoke<ChordSuggestion>("chord_suggest", { mix }));
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setBusy(false);
    }
  };
  const applySuggestion = () => {
    if (!sugg) return;
    onChange((m) => ({ ...m, key: m.key ?? sugg.key, chords: sugg.chords.map(({ beat, name }) => ({ beat, name })) }));
    setNote(t.chords.count(sugg.chords.length));
    setSugg(null);
  };

  const accompany = async () => {
    setErr("");
    try {
      const part = await invoke<MidiPart>("chord_accompany", { chords, beatsPerBar: bpb, pattern });
      const name = t.chords.trackName(t.chords.patterns[pattern]);
      onAddTrack(part, name);
      setNote(t.chords.accompanied(name, part.notes.length));
    } catch (x) {
      setErr(errorText(x));
    }
  };

  const spans = chordSpans(chords, bpb);
  const indexOf = (c: ChordMark) => chords.findIndex((x) => x.beat === c.beat && x.name === c.name);

  return (
    <>
      <div className="track chord-row">
        <div className="track-head">
          <div className="row">
            <strong className="small-text">{t.chords.lane}</strong>
            <select
              className="chord-key small-text"
              aria-label={t.chords.key}
              title={t.chords.key}
              value={mix.key ?? ""}
              onChange={(e) => onChange((m) => ({ ...m, key: e.target.value || null }))}
            >
              <option value="">{t.chords.key}：{t.chords.noKey}</option>
              {KEYS.map((k) => (
                <option key={k} value={k}>
                  {k}
                </option>
              ))}
            </select>
          </div>
          <button className={`ms${panel ? " on" : ""}`} aria-pressed={panel} onClick={() => setPanel(!panel)}>
            {t.chords.panel}
          </button>
        </div>
        <div
          className="lane chord-lane"
          style={laneStyle}
          aria-label={t.chords.laneLabel}
          onPointerDown={(e) => {
            if (e.button !== 0 || (e.target as HTMLElement).closest("[data-chord]")) return;
            const r = e.currentTarget.getBoundingClientRect();
            const beat = Math.max(0, Math.floor(((e.clientX - r.left) / pps - tempo.offset) / beatLen + 1e-6));
            const i = chords.findIndex((c) => Math.abs(c.beat - beat) < 1e-6);
            setEdit({ beat, index: i >= 0 ? i : null, name: i >= 0 ? chords[i].name : "", err: "" });
          }}
        >
          {spans.map((c) => {
            const i = indexOf(c);
            const left = (tempo.offset + c.beat * beatLen) * pps;
            return (
              <button
                key={`${c.beat}-${c.name}`}
                data-chord={i}
                className={`chord-chip small-text${c.name === NO_CHORD ? " nc" : ""}${edit?.index === i ? " on" : ""}`}
                style={{ left, width: Math.max(18, (c.end - c.beat) * beatLen * pps - 2) }}
                title={`${c.name}・${where(c.beat)}`}
                onClick={() => setEdit({ beat: c.beat, index: i, name: c.name, err: "" })}
              >
                {c.name}
              </button>
            );
          })}
          {!chords.length && <span className="midi-empty small-text">{t.chords.empty}</span>}
          <span className="playhead" style={{ left: pos * pps }} />
        </div>
      </div>

      {edit && (
        <div className="chord-pop small-text" role="dialog" aria-label={t.chords.name}>
          <div className="row tools">
            <span className="muted">{where(edit.beat)}</span>
            <label className="field">
              <span>{t.chords.name}</span>
              <input
                autoFocus
                value={edit.name}
                placeholder={t.chords.namePlaceholder}
                maxLength={24}
                onChange={(e) => setEdit({ ...edit, name: e.target.value, err: "" })}
                onKeyDown={(e) => {
                  if (e.key === "Enter") commit(edit);
                  if (e.key === "Escape") setEdit(null);
                }}
              />
            </label>
            <button className="primary" disabled={!edit.name.trim()} onClick={() => commit(edit)}>
              {t.chords.ok}
            </button>
            {edit.index != null && <button onClick={() => removeChord(edit)}>{t.chords.remove}</button>}
            <button className="link" onClick={() => setEdit(null)}>
              {t.chords.cancel}
            </button>
          </div>
          {info && (
            <div className="chips">
              <span className="muted">{t.chords.diatonic(info.key)}</span>
              {[...info.triads, ...info.sevenths, NO_CHORD].map((n) => (
                <button key={n} className="chip" onClick={() => commit(edit, n)}>
                  {n}
                </button>
              ))}
            </div>
          )}
          {edit.err && <p className="error">{edit.err}</p>}
          <p className="muted">{t.chords.nameHint}</p>
        </div>
      )}

      {panel && (
        <div className="chord-pop small-text">
          <h4>{t.chords.presets}</h4>
          {info ? (
            <>
              <div className="chips">
                {info.presets.map((p, i) => (
                  <button key={p.id} className={`chip${preset === i ? " on" : ""}`} aria-pressed={preset === i} onClick={() => setPreset(i)} title={p.chords.join("–")}>
                    {p.roman}：{p.chords.length > 4 ? `${p.chords.slice(0, 4).join("–")}…` : p.chords.join("–")}
                  </button>
                ))}
              </div>
              <div className="row tools">
                <span className="field">
                  <label htmlFor="ch-start">{t.chords.startBar}</label>
                  <input id="ch-start" type="number" min={1} max={999} value={startBar} onChange={(e) => setStartBar(Math.max(1, Math.round(Number(e.target.value) || 1)))} />
                </span>
                <span className="field">
                  <label htmlFor="ch-rep">{t.chords.repeat}</label>
                  <select id="ch-rep" value={repeat} onChange={(e) => setRepeat(Number(e.target.value))}>
                    {[1, 2, 4, 8].map((n) => (
                      <option key={n} value={n}>
                        {t.chords.times(n)}
                      </option>
                    ))}
                  </select>
                </span>
                <button className="primary" onClick={applyPreset}>
                  {t.chords.apply}
                </button>
              </div>
            </>
          ) : (
            <p className="muted">{t.chords.presetsNeedKey}</p>
          )}

          <div className="row tools">
            <button onClick={suggest} disabled={busy}>
              {busy ? t.chords.suggesting : t.chords.suggest}
            </button>
          </div>
          {sugg && (
            <div>
              <p className="mono">{t.chords.suggestion(sugg.key, sugg.key_r, sugg.bars, sugg.mean_r)}</p>
              <p className="mono muted">{sugg.chords.map((c) => `${Math.floor(c.beat / bpb) + 1}:${c.name}`).join("  ")}</p>
              <button className="primary" onClick={applySuggestion}>
                {t.chords.applySuggestion(sugg.chords.length)}
              </button>
            </div>
          )}
          <p className="muted">{t.chords.suggestHint}</p>

          <h4>{t.chords.accompany}</h4>
          <div className="row tools">
            <span className="field">
              <label htmlFor="ch-pat">{t.chords.pattern}</label>
              <select id="ch-pat" value={pattern} onChange={(e) => setPattern(e.target.value as ChordPattern)}>
                {PATTERNS.map((p) => (
                  <option key={p} value={p}>
                    {t.chords.patterns[p]}
                  </option>
                ))}
              </select>
            </span>
            <button className="primary" disabled={!chords.length || mix.tracks.length >= MAX_TRACKS} onClick={accompany}>
              {t.chords.accompany}
            </button>
            {mix.tracks.length >= MAX_TRACKS && <span className="muted">{t.chords.full}</span>}
          </div>
          <p className="muted">{t.chords.accompanyHint}</p>
          <div className="row tools">
            <span className="muted">{t.chords.count(chords.length)}</span>
            {chords.length > 0 && (
              <button
                className="link"
                onClick={() => window.confirm(t.chords.clearConfirm(chords.length)) && onChange((m) => ({ ...m, chords: [] }))}
              >
                {t.chords.clear}
              </button>
            )}
            <span className="muted">{t.chords.exportNote}</span>
          </div>
          {note && <p className="note">{note}</p>}
          {err && <p className="error">{err}</p>}
        </div>
      )}
    </>
  );
}
